use std::io::IoSlice;
use std::num::NonZero;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use flate2::{Compress, Compression, FlushCompress, Status};

use super::frames_core::{Packing, packing, stored_head};
use super::text::{Shared, Text};

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Text {
        head: String,
        tail: Option<Arc<Shared>>,
    },
    Packed {
        head: Vec<u8>,
        tail: Option<Arc<[u8]>>,
    },
}

impl Frame {
    #[must_use]
    pub const fn text(text: String) -> Self {
        Self::Text {
            head: text,
            tail: None,
        }
    }

    fn parts(&self) -> (&[u8], &[u8]) {
        match self {
            Self::Text { head, tail } => (
                head.as_bytes(),
                tail.as_ref().map_or(&[], |tail| tail.text().as_bytes()),
            ),
            Self::Packed { head, tail } => (head, tail.as_deref().unwrap_or(&[])),
        }
    }

    #[must_use]
    pub fn slices(&self) -> [IoSlice<'_>; 2] {
        let (head, tail) = self.parts();
        [IoSlice::new(head), IoSlice::new(tail)]
    }

    #[must_use]
    pub fn len(&self) -> usize {
        let (head, tail) = self.parts();
        head.len().saturating_add(tail.len())
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn joined(self) -> Result<String, Vec<u8>> {
        match self {
            Self::Text { mut head, tail } => {
                if let Some(tail) = tail {
                    head.push_str(tail.text());
                }
                Ok(head)
            }
            Self::Packed { mut head, tail } => {
                head.extend_from_slice(tail.as_deref().unwrap_or(&[]));
                Err(head)
            }
        }
    }
}

impl Shared {
    pub(super) fn most_packed(&self) -> usize {
        if packing(self.is_marked(), 0, self.text().len()) == Packing::Split {
            self.text().len().div_ceil(2)
        } else {
            0
        }
    }
}

impl Text {
    fn packing(&self) -> Packing {
        let tail = self.tail.as_ref().map_or(0, |tail| tail.text().len());
        packing(!self.is_unmarked(), self.head.len(), tail)
    }

    #[must_use]
    pub fn may_be_compressed(&self) -> bool {
        self.packing() != Packing::Plain
    }

    fn plain(self) -> Frame {
        Frame::Text {
            head: self.head,
            tail: self.tail,
        }
    }

    #[must_use]
    pub fn pack(self, compresses: bool) -> Frame {
        let packing = if compresses {
            self.packing()
        } else {
            Packing::Plain
        };
        let packed = match (packing, &self.tail) {
            (Packing::Plain, _) | (_, None) => None,
            (Packing::Whole, Some(tail)) => {
                let most = self.head.len().saturating_add(tail.text().len());
                deflated(&[self.head.as_bytes(), tail.text().as_bytes()], most)
                    .map(|head| Frame::Packed { head, tail: None })
            }
            (Packing::Split, Some(tail)) => split(&self.head, tail),
        };
        packed.unwrap_or_else(|| self.plain())
    }
}

fn split(head: &str, tail: &Arc<Shared>) -> Option<Frame> {
    let stored = stored_head(u32::try_from(head.len()).ok()?)?;
    let packed = tail
        .packed
        .get_or_init(|| deflated(&[tail.text().as_bytes()], tail.most_packed()).map(Arc::from));
    let packed = packed.as_ref()?;
    let mut front = Vec::with_capacity(stored.len().saturating_add(head.len()));
    front.extend_from_slice(&stored);
    front.extend_from_slice(head.as_bytes());
    Some(Frame::Packed {
        head: front,
        tail: Some(Arc::clone(packed)),
    })
}

struct Compressors {
    idle: Mutex<Vec<Compress>>,
    most: usize,
}

impl Compressors {
    fn idle(&self) -> MutexGuard<'_, Vec<Compress>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn compressors() -> &'static Compressors {
    static COMPRESSORS: OnceLock<Compressors> = OnceLock::new();
    COMPRESSORS.get_or_init(|| Compressors {
        idle: Mutex::default(),
        most: std::thread::available_parallelism().map_or(1, NonZero::get),
    })
}

fn deflated(parts: &[&[u8]], most: usize) -> Option<Vec<u8>> {
    let compressors = compressors();
    let idle = compressors.idle().pop();
    let mut compress = idle.unwrap_or_else(|| Compress::new(Compression::default(), false));
    let mut packed = Vec::with_capacity(most);
    let done = fill(&mut compress, parts, &mut packed);
    compress.reset();
    let mut idle = compressors.idle();
    if idle.len() < compressors.most {
        idle.push(compress);
    }
    drop(idle);
    packed.shrink_to_fit();
    done.then_some(packed)
}

fn fill(compress: &mut Compress, parts: &[&[u8]], packed: &mut Vec<u8>) -> bool {
    let Some((last, first)) = parts.split_last() else {
        return false;
    };
    for part in first {
        let before = compress.total_in();
        let taken = compress.compress_vec(part, packed, FlushCompress::None);
        let read = compress.total_in().saturating_sub(before);
        if taken.is_err() || usize::try_from(read) != Ok(part.len()) {
            return false;
        }
    }
    matches!(
        compress.compress_vec(last, packed, FlushCompress::Finish),
        Ok(Status::StreamEnd)
    )
}
