use std::io::Cursor;

use hegel::generators as gs;
use image::{DynamicImage, ImageFormat as Codec, Rgb, RgbImage};
use norn_workers::media::archive::{self, ArchiveFormat as AF, Member};
use norn_workers::media::audio::{self, AudioOutput, SampleRate};
use norn_workers::media::image::{self as img, ImageFormat, Operation, Size};
use norn_workers::media::table::{self, TableFormat as TF};
use norn_workers::{EvidenceProvenance as EP, parsers::table::Delimiter};

#[hegel::test(crate::hegel_cases(16))]
fn deterministic_image_resize_crop_and_metadata_strip(tc: hegel::TestCase) {
    let pixel: [u8; 3] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let size = tc.draw(crate::ints::<u32>(1, 8));
    let mut orig = Cursor::new(Vec::new());
    let rgb = DynamicImage::ImageRgb8(RgbImage::from_pixel(8, 4, Rgb(pixel)));
    rgb.write_to(&mut orig, Codec::Png).expect("PNG");
    let sz = |width, height| Size { width, height };
    let crop = Operation::Crop {
        x: 0,
        y: 0,
        size: sz(size, 2),
    };
    for (op, width) in [(Operation::Thumbnail(sz(4, 4)), 4), (crop, size)] {
        let run = || img::transform(orig.get_ref(), op, ImageFormat::Png).expect("img");
        let edited = run();
        assert_eq!(edited, run());
        assert_eq!(edited.output, EP::of(&edited.bytes));
        let dec = image::load_from_memory(&edited.bytes).expect("PNG");
        assert_eq!((dec.width(), dec.height()), (width, 2));
        assert!(dec.to_rgb8().pixels().all(|p| p.0 == pixel));
    }
}

#[hegel::test(crate::hegel_cases(16))]
fn archive_and_tabular_formats_roundtrip(tc: hegel::TestCase) {
    let bytes = tc.draw(gs::binary().min_size(1).max_size(255));
    let n = tc.draw(crate::ints::<u16>(1, 9998));
    let members = [Member {
        name: "evidence/row.json".into(),
        bytes,
    }];
    for fmt in [AF::Zip, AF::Tar, AF::TarZstd] {
        let packed = archive::pack(&members, fmt).expect("pack");
        assert_eq!(
            archive::unpack(&packed.bytes, fmt).expect("unpack").value,
            members
        );
    }
    let src = format!("one,two,three\nArabic{n},  ,٤\n");
    let (raw, csv) = (src.as_bytes(), TF::Csv(Delimiter::Comma));
    let input = table::read(raw, csv).expect("CSV").value;
    for fmt in [TF::JsonLines, TF::Xlsx, TF::Parquet] {
        let out = table::convert(raw, csv, fmt).expect("convert");
        assert_eq!(out, table::convert(raw, csv, fmt).expect("repeat"));
        assert_eq!(table::read(&out.bytes, fmt).expect("read").value, input);
    }
}

#[hegel::test(crate::hegel_cases(16))]
fn signed_pcm_normalization_preserves_channel_and_frame_counts(tc: hegel::TestCase) {
    let samples: [i16; 4] = tc.draw(gs::arrays(gs::integers::<i16>()));
    let hdr = b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x08\0\0\0";
    let mut wav = hdr.to_vec();
    wav.extend(samples.into_iter().flat_map(i16::to_le_bytes));
    let i = audio::inspect(&wav).expect("WAV").value;
    assert_eq!((i.channels, i.frames, i.duration_us), (1, 4, 500));
    let rate = SampleRate::Hertz(16_000);
    let norm = audio::normalize(&wav, rate, AudioOutput::WavS16Le).expect("resample");
    let o = audio::inspect(&norm.bytes).expect("WAV").value;
    assert_eq!(
        (o.channels, o.sample_rate_hz, o.frames, o.duration_us),
        (1, 16_000, 8, 500)
    );
}
