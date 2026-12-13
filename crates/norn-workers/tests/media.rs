use hegel::generators as gs;
use std::io::Cursor;

use image::{DynamicImage, ImageFormat as Codec, Rgb, RgbImage};
use norn_workers::{
    EvidenceProvenance,
    media::{
        archive::{
            self,
            ArchiveFormat::{Tar, TarZstd, Zip},
            Member,
        },
        audio::{self, AudioOutput, SampleRate},
        image::{self as transforms, ImageFormat, Operation, Size},
        table::{
            self,
            TableFormat::{self, JsonLines, Parquet, Xlsx},
        },
    },
    parsers::table::Delimiter,
};

#[hegel::test(crate::hegel_cases(16))]
fn deterministic_image_resize_crop_and_metadata_strip(tc: hegel::TestCase) {
    let pixel: [u8; 3] = tc.draw(gs::arrays(gs::integers::<u8>()));
    let size = tc.draw(crate::ints::<u32>(1, 8));
    let image = RgbImage::from_pixel(8, 4, Rgb(pixel));
    let mut original = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut original, Codec::Png)
        .expect("fixture PNG");
    let dims = |width, height| Size { width, height };
    let crop = Operation::Crop {
        x: 0,
        y: 0,
        size: dims(size, 2),
    };
    for (operation, expected) in [(Operation::Thumbnail(dims(4, 4)), 4), (crop, size)] {
        let edit = || transforms::transform(original.get_ref(), operation, ImageFormat::Png);
        let edited = edit().expect("image");
        assert_eq!(edited, edit().expect("image repeat"));
        assert_eq!(edited.output, EvidenceProvenance::of(&edited.bytes));
        let decoded = image::load_from_memory(&edited.bytes).expect("output PNG");
        assert_eq!((decoded.width(), decoded.height()), (expected, 2));
        assert!(decoded.to_rgb8().pixels().all(|p| p.0 == pixel));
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
    for format in [Zip, Tar, TarZstd] {
        let packed = archive::pack(&members, format).expect("archive");
        let unpacked = archive::unpack(&packed.bytes, format).expect("unpacked archive");
        assert_eq!(unpacked.value, members);
    }
    let source = format!("one,two,three\nArabic{n},  ,٤\n");
    let raw = source.as_bytes();
    let csv = TableFormat::Csv(Delimiter::Comma);
    let input = table::read(raw, csv).expect("CSV");
    for format in [JsonLines, Xlsx, Parquet] {
        let converted = table::convert(raw, csv, format).expect("table transform");
        let again = table::convert(raw, csv, format).expect("same table transform");
        assert_eq!(converted, again);
        let decoded = table::read(&converted.bytes, format).expect("read exported table");
        assert_eq!(decoded.value, input.value);
    }
}

#[hegel::test(crate::hegel_cases(16))]
fn signed_pcm_normalization_preserves_channel_and_frame_counts(tc: hegel::TestCase) {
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
    let inspected = audio::inspect(&wav).expect("WAV").value;
    let shape = (inspected.channels, inspected.frames, inspected.duration_us);
    assert_eq!(shape, (1, 4, 500));
    let normalized = audio::normalize(&wav, SampleRate::Hertz(16_000), AudioOutput::WavS16Le)
        .expect("resampled audio");
    let info = audio::inspect(&normalized.bytes)
        .expect("resampled WAV")
        .value;
    let shape = (
        info.channels,
        info.sample_rate_hz,
        info.frames,
        info.duration_us,
    );
    assert_eq!(shape, (1, 16_000, 8, 500));
}
