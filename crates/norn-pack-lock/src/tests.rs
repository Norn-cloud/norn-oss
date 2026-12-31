use super::{
    AddRequest, Files, LOCK_FILE, PackKind, Pending, Project, Repository, Source, add,
    apply_update, locked, project_sources, resume_update, stage_update, store,
};
use serde_json::Value;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

const PENDING: &str = ".norn/pack-updates/hr";

#[derive(Default)]
struct MemoryProject(RefCell<Files>);

impl Project for MemoryProject {
    type Guard = ();

    fn lock(&self) -> Result<(), String> {
        Ok(())
    }

    fn read(&self, rel: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.0.borrow().get(rel).cloned())
    }

    fn read_tree(&self, rel: &str) -> Result<Files, String> {
        let prefix = format!("{rel}/");
        Ok(self
            .0
            .borrow()
            .iter()
            .filter_map(|(path, bytes)| {
                Some((path.strip_prefix(&prefix)?.to_owned(), bytes.clone()))
            })
            .collect())
    }

    fn layout(&self, rel: &str) -> Result<Vec<(String, bool)>, String> {
        Ok(self
            .read_tree(rel)?
            .into_keys()
            .map(|path| (path, false))
            .collect())
    }

    fn write_file(&self, rel: &str, bytes: &[u8]) -> Result<(), String> {
        self.0.borrow_mut().insert(rel.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn write_document(&self, rel: &str, document: &Value) -> Result<(), String> {
        self.write_file(rel, document.to_string().as_bytes())
    }

    fn remove(&self, rel: &str) -> Result<(), String> {
        self.0.borrow_mut().remove(rel);
        Ok(())
    }

    fn remove_tree(&self, rel: &str) -> Result<(), String> {
        let prefix = format!("{rel}/");
        self.0
            .borrow_mut()
            .retain(|path, _| !path.starts_with(&prefix));
        Ok(())
    }
}

static HISTORY: [&str; 3] = ["one\n", "one\ntwo\n", "one\ntwo\nthree\n"];

struct Commits(&'static [&'static str]);

fn commit_id(index: usize) -> String {
    format!("{index:040x}")
}

impl Repository for Commits {
    fn resolve(&self, reference: &str) -> Result<String, String> {
        if reference == "main" {
            return Ok(commit_id(self.0.len().saturating_sub(1)));
        }
        Ok(reference.to_owned())
    }

    fn pack_info(&self, _commit: &str, pack: &str) -> Result<(String, Option<PackKind>), String> {
        Ok((format!("packs/{pack}"), Some(PackKind::SourceV2)))
    }

    fn files(&self, commit: &str, _path: &str) -> Result<Files, String> {
        let index = (0..self.0.len())
            .find(|index| commit_id(*index) == commit)
            .ok_or("unknown commit")?;
        Ok(Files::from([(
            "hr.ts".to_owned(),
            self.0[index].as_bytes().to_vec(),
        )]))
    }
}

fn refuses<T: std::fmt::Debug>(result: Result<T, String>, needle: &str) {
    let error = result.unwrap_err();
    assert!(error.contains(needle), "{needle}: {error}");
}

fn rebind_lock_format(root: &MemoryProject) {
    let mut pending = Pending::read(root, "hr", &locked(root, "hr").unwrap()).unwrap();
    pending.lock_format = "norn-pack-lock/3".to_owned();
    pending.write(root, PENDING).unwrap();
}

#[test]
fn compatible_source_bundle_enforces_format_and_pack_receipt() {
    let at = |count: usize| move |_: &Source| Ok(Commits(&HISTORY[..count]));
    let root = MemoryProject::default();
    let request = AddRequest {
        pack: "hr",
        from: "https://example.invalid/packs.git",
        reference: "main",
        to: None,
        required_kind: None,
    };
    add(&root, at(1), Path::new("/project"), request).unwrap();
    let lock_v1 = root.read(LOCK_FILE).unwrap().unwrap();
    let bundle_v1 = store::CompatibleSourceBundle::verify(&lock_v1, store::LOCK_FORMAT).unwrap();
    assert_eq!(bundle_v1.format(), store::LOCK_FORMAT);
    assert_eq!(
        bundle_v1.clone().into_sources(),
        [PathBuf::from("packs/hr")]
    );
    let hr_v1 = bundle_v1.pack_digest("hr").unwrap().to_owned();
    bundle_v1
        .verify_pack_receipt("hr", store::LOCK_FORMAT, &hr_v1)
        .unwrap();

    let other_format = String::from_utf8(lock_v1.clone()).unwrap().replacen(
        store::LOCK_FORMAT,
        "norn-pack-lock/3",
        1,
    );
    let incoming = project_sources(other_format.as_bytes());
    assert!(
        incoming.is_err(),
        "an incoming pack lock with another format must be refused"
    );
    refuses(incoming, "is not norn-pack-lock/2");

    let bad_format = store::CompatibleSourceBundle::verify(&lock_v1, "norn-pack-lock/3");
    assert!(
        bad_format.is_err(),
        "upgraded pack lock format must be refused"
    );
    refuses(bad_format, "expected format");
    let bad_receipt_format = bundle_v1.verify_pack_receipt("hr", "norn-pack-lock/3", &hr_v1);
    assert!(
        bad_receipt_format.is_err(),
        "mismatched receipt format must be refused"
    );
    refuses(bad_receipt_format, "does not match receipt format");

    stage_update(&root, at(2), "hr", None).unwrap();
    apply_update(&root, "hr").unwrap();
    resume_update(&root, at(2), "hr", &[]).unwrap();
    let lock_v2 = root.read(LOCK_FILE).unwrap().unwrap();
    let bundle_v2 = store::CompatibleSourceBundle::verify(&lock_v2, store::LOCK_FORMAT).unwrap();
    let drifted = bundle_v2.verify_pack_receipt("hr", store::LOCK_FORMAT, &hr_v1);
    assert!(
        drifted.is_err(),
        "drifted pack entry digest must be refused"
    );
    refuses(drifted, "does not match receipt digest");

    stage_update(&root, at(3), "hr", None).unwrap();
    rebind_lock_format(&root);
    let bad_apply_format = apply_update(&root, "hr");
    assert!(
        bad_apply_format.is_err(),
        "apply must verify staged pack receipt format before writing files"
    );
    refuses(bad_apply_format, "does not match receipt format");
    assert_eq!(
        root.read("packs/hr/hr.ts").unwrap().unwrap(),
        HISTORY[1].as_bytes()
    );

    stage_update(&root, at(3), "hr", None).unwrap();
    apply_update(&root, "hr").unwrap();
    rebind_lock_format(&root);
    let bad_resume_format = resume_update(&root, at(3), "hr", &[]);
    assert!(
        bad_resume_format.is_err(),
        "resume must verify staged pack receipt format before updating lock"
    );
    refuses(bad_resume_format, "does not match receipt format");
    assert_eq!(root.read(LOCK_FILE).unwrap().unwrap(), lock_v2);
}
