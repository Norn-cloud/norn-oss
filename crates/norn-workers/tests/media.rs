use norn_testkit::hegel::generators as gs;
use std::io::Cursor;

use image::{DynamicImage, ImageFormat as Codec, Rgb, RgbImage};
use norn_workers::{
    EvidenceProvenance,
    media::{
        archive::{self, ArchiveFormat, Member},
        audio::{self, AudioOutput, SampleRate},
        image::{self as transforms, ImageFormat, Operation, Size},
        table::{self, TableFormat},
    },
    parsers::table::Delimiter,
};

#[test]
#[rustfmt::skip]
fn deterministic_image_resize_crop_and_metadata_strip() {
    assert_hegel(16, |tc| {
        let pixel: [u8; 3] = tc.draw(gs::arrays(gs::integers::<u8>()));
        let size = tc.draw(gs::integers::<u32>().min_value(1).max_value(8));
    let image = RgbImage::from_pixel(8, 4, Rgb(pixel));
    let mut original = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut original, Codec::Png)
        .expect("fixture PNG");
    for operation in [Operation::Thumbnail(Size {width:4,height:4}), Operation::Crop { x:0, y:0, size:Size {width:size,height:2} }] {
        let expected = if matches!(operation, Operation::Thumbnail(_)) {4} else {size};
        let edited =
            transforms::transform(original.get_ref(), operation, ImageFormat::Png).expect("image");
        assert_eq!(
            edited,
            transforms::transform(original.get_ref(), operation, ImageFormat::Png)
                .expect("image repeat")
        );
        assert_eq!(edited.output, EvidenceProvenance::of(&edited.bytes));
        let decoded = image::load_from_memory(&edited.bytes).expect("output PNG");
        assert_eq!((decoded.width(), decoded.height()), (expected,2));
        assert!(decoded.to_rgb8().pixels().all(|p| p.0 == pixel));
    }
    });
}

#[test]
#[rustfmt::skip]
fn archive_and_tabular_formats_roundtrip() {
    assert_hegel(16, |tc| {
        let bytes = tc.draw(gs::vecs(gs::integers::<u8>()).min_size(1).max_size(255));
        let n = tc.draw(gs::integers::<u16>().min_value(1).max_value(9998));
    let members = [Member {
        name: "evidence/row.json".into(),
        bytes,
    }];
    for format in [
        ArchiveFormat::Zip,
        ArchiveFormat::Tar,
        ArchiveFormat::TarZstd,
    ] {
        let packed = archive::pack(&members, format).expect("archive");
        assert_eq!(
            archive::unpack(&packed.bytes, format)
                .expect("unpacked archive")
                .value,
            members
        );
    }
    let source = format!("one,two,three\nArabic{n},  ,٤\n");
    let raw = source.as_bytes();
    let csv = TableFormat::Csv(Delimiter::Comma);
    let input = table::read(raw, csv).expect("CSV");
    for format in [
        TableFormat::JsonLines,
        TableFormat::Xlsx,
        TableFormat::Parquet,
    ] {
        let converted = table::convert(raw, csv, format).expect("table transform");
        assert_eq!(
            converted,
            table::convert(raw, csv, format).expect("same table transform")
        );
        let decoded = table::read(&converted.bytes, format).expect("read exported table");
        assert_eq!(decoded.value, input.value);
    }
    });
}

#[test]
#[rustfmt::skip]
fn signed_pcm_normalization_preserves_channel_and_frame_counts() {
    assert_hegel(16, |tc| {
        let samples: [i16; 4] = tc.draw(gs::arrays(gs::integers::<i16>()));
    let mut wav = b"RIFF".to_vec();
    wav.extend(44_u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([1_u16, 1].into_iter().flat_map(u16::to_le_bytes));
    wav.extend([8_000_u32, 16_000].into_iter().flat_map(u32::to_le_bytes));
    wav.extend([2_u16, 16].into_iter().flat_map(u16::to_le_bytes));
    wav.extend_from_slice(b"data");
    wav.extend(8_u32.to_le_bytes());
    wav.extend(samples.into_iter().flat_map(i16::to_le_bytes));
    let inspected = audio::inspect(&wav).expect("WAV");
    assert_eq!(
        (
            inspected.value.channels,
            inspected.value.frames,
            inspected.value.duration_us
        ),
        (1, 4, 500)
    );
    let normalized = audio::normalize(&wav, SampleRate::Hertz(16_000), AudioOutput::WavS16Le)
        .expect("resampled audio");
    let info = audio::inspect(&normalized.bytes)
        .expect("resampled WAV")
        .value;
    assert_eq!(
        (
            info.channels,
            info.sample_rate_hz,
            info.frames,
            info.duration_us
        ),
        (1, 16_000, 8, 500)
    );
    });
}

fn assert_hegel(cases: u64, property: impl FnMut(norn_testkit::hegel::TestCase)) {
    use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};
    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled);
    Hegel::new(property)
        .settings(settings.suppress_health_check([HealthCheck::TooSlow]))
        .run();
}
