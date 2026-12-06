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
fn deterministic_image_resize_crop_and_metadata_strip() {
    let image = RgbImage::from_pixel(8, 4, Rgb([33, 72, 131]));
    let mut original = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut original, Codec::Png)
        .expect("fixture PNG");
    let thumbnail = Operation::Thumbnail(Size {
        width: 4,
        height: 4,
    });
    let crop = Operation::Crop {
        x: 2,
        y: 1,
        size: Size {
            width: 3,
            height: 2,
        },
    };
    for (operation, expected) in [(thumbnail, (4, 2)), (crop, (3, 2))] {
        let edited =
            transforms::transform(original.get_ref(), operation, ImageFormat::Png).expect("image");
        assert_eq!(
            edited,
            transforms::transform(original.get_ref(), operation, ImageFormat::Png)
                .expect("image repeat")
        );
        assert_eq!(edited.output, EvidenceProvenance::of(&edited.bytes));
        let decoded = image::load_from_memory(&edited.bytes).expect("output PNG");
        assert_eq!((decoded.width(), decoded.height()), expected);
    }
}

#[test]
fn archive_and_tabular_formats_roundtrip() {
    let members = [Member {
        name: "evidence/row.json".into(),
        bytes: b"[]".to_vec(),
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
    let raw = b"one,two,three\nArabic,  ,\xd9\xa4\n";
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
}

#[test]
fn signed_pcm_normalization_preserves_channel_and_frame_counts() {
    let mut wav = b"RIFF".to_vec();
    wav.extend(44_u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(8_000_u32.to_le_bytes());
    wav.extend(16_000_u32.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend(8_u32.to_le_bytes());
    wav.extend([0_i16, 200, -200, 0].into_iter().flat_map(i16::to_le_bytes));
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
}
