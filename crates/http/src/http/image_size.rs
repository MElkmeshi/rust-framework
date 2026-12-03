//! Reads an image's width and height from its header, as PHP's `getimagesize` does, without
//! decoding the image.

use std::io::SeekFrom;
use std::path::Path;

use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// The bytes that hold the size of a PNG, GIF, BMP, or WebP image.
const HEADER: usize = 30;

/// The width and height of the JPEG, PNG, GIF, BMP, or WebP image at `path`, in pixels. Returns
/// `None` for another format, a truncated header, or an image without pixels.
pub(crate) async fn read(path: &Path) -> Option<(u32, u32)> {
    let mut file = tokio::fs::File::open(path).await.ok()?;
    let mut header = Vec::with_capacity(HEADER);
    (&mut file).take(HEADER as u64).read_to_end(&mut header).await.ok()?;

    let (width, height) = match header.as_slice() {
        [0xFF, 0xD8, ..] => {
            file.seek(SeekFrom::Start(2)).await.ok()?;
            jpeg(&mut file).await?
        }
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', ..] => png(&header)?,
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => gif(&header)?,
        [b'B', b'M', ..] => bmp(&header)?,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(&header)?,
        _ => return None,
    };

    (width > 0 && height > 0).then_some((width, height))
}

fn png(header: &[u8]) -> Option<(u32, u32)> {
    if header.get(12..16)? != b"IHDR" {
        return None;
    }
    Some((big_endian(header.get(16..20)?), big_endian(header.get(20..24)?)))
}

fn gif(header: &[u8]) -> Option<(u32, u32)> {
    Some((little_endian(header.get(6..8)?), little_endian(header.get(8..10)?)))
}

fn bmp(header: &[u8]) -> Option<(u32, u32)> {
    if little_endian(header.get(14..18)?) == 12 {
        return Some((little_endian(header.get(18..20)?), little_endian(header.get(20..22)?)));
    }
    let signed = |bytes: &[u8]| little_endian(bytes).cast_signed().unsigned_abs();
    Some((signed(header.get(18..22)?), signed(header.get(22..26)?)))
}

fn webp(header: &[u8]) -> Option<(u32, u32)> {
    match header.get(12..16)? {
        b"VP8 " => {
            if header.get(23..26)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            Some((
                little_endian(header.get(26..28)?) & 0x3FFF,
                little_endian(header.get(28..30)?) & 0x3FFF,
            ))
        }
        b"VP8L" => {
            if *header.get(20)? != 0x2F {
                return None;
            }
            let bits = little_endian(header.get(21..25)?);
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" => Some((
            little_endian(header.get(24..27)?) + 1,
            little_endian(header.get(27..30)?) + 1,
        )),
        _ => None,
    }
}

/// Walks a JPEG's segments, from just after its start marker, to the frame header that holds its
/// size. Other segments, such as Exif data, are skipped without being read.
async fn jpeg(file: &mut tokio::fs::File) -> Option<(u32, u32)> {
    loop {
        if file.read_u8().await.ok()? != 0xFF {
            return None;
        }
        let mut marker = file.read_u8().await.ok()?;
        while marker == 0xFF {
            marker = file.read_u8().await.ok()?;
        }
        match marker {
            0x01 | 0xD0..=0xD7 => continue,
            0xD8..=0xDA => return None,
            _ => {}
        }
        let length = file.read_u16().await.ok()?;
        let frame = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if frame {
            let mut size = [0; 5];
            file.read_exact(&mut size).await.ok()?;
            return Some((big_endian(&size[3..5]), big_endian(&size[1..3])));
        }
        file.seek(SeekFrom::Current(i64::from(length.checked_sub(2)?)))
            .await
            .ok()?;
    }
}

fn big_endian(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |value, byte| (value << 8) | u32::from(*byte))
}

fn little_endian(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .rev()
        .fold(0, |value, byte| (value << 8) | u32::from(*byte))
}

#[cfg(test)]
mod tests {
    use super::read;

    async fn size_of(bytes: &[u8]) -> Option<(u32, u32)> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        read(file.path()).await
    }

    fn jpeg(exif: usize, frame: u8) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        bytes.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        let length = u16::try_from(exif + 2).unwrap();
        bytes.extend_from_slice(&[0xFF, 0xE1]);
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend(std::iter::repeat_n(0xFF, exif));
        bytes.extend_from_slice(&[0xFF, 0xFF, frame, 0x00, 0x11, 0x08, 0x01, 0xE0, 0x02, 0x80, 0x03]);
        bytes.extend_from_slice(&[0; 9]);
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        bytes
    }

    #[tokio::test]
    async fn jpegs_are_read_past_metadata_beyond_the_sniffed_bytes() {
        assert_eq!(size_of(&jpeg(0, 0xC0)).await, Some((640, 480)));
        assert_eq!(size_of(&jpeg(20_000, 0xC2)).await, Some((640, 480)));
        assert_eq!(size_of(&jpeg(10, 0xC4)).await, None);
        assert_eq!(size_of(&[0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02]).await, None);
    }

    #[tokio::test]
    async fn pngs_gifs_bmps_and_webps_are_read_from_their_header() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&[0, 0, 0x03, 0x20, 0, 0, 0x02, 0x58, 8, 6, 0, 0, 0]);
        assert_eq!(size_of(&png).await, Some((800, 600)));

        let gif = b"GIF89a\x40\x01\xF0\x00\x80\0\0";
        assert_eq!(size_of(gif).await, Some((320, 240)));

        let mut bmp = vec![b'B', b'M'];
        bmp.extend_from_slice(&[0; 12]);
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&16i32.to_le_bytes());
        bmp.extend_from_slice(&(-9i32).to_le_bytes());
        assert_eq!(size_of(&bmp).await, Some((16, 9)));

        let mut core = vec![b'B', b'M'];
        core.extend_from_slice(&[0; 12]);
        core.extend_from_slice(&12u32.to_le_bytes());
        core.extend_from_slice(&[4, 0, 3, 0]);
        assert_eq!(size_of(&core).await, Some((4, 3)));

        let riff = |chunk: &[u8], data: &[u8]| [b"RIFF\0\0\0\0WEBP".as_slice(), chunk, b"\0\0\0\0", data].concat();
        let lossy = riff(b"VP8 ", &[0, 0, 0, 0x9D, 0x01, 0x2A, 0x90, 0x01, 0x2C, 0x01]);
        assert_eq!(size_of(&lossy).await, Some((400, 300)));
        let width = 400 - 1;
        let height = 300 - 1;
        let bits: u32 = width | (height << 14);
        let lossless = riff(b"VP8L", &[[0x2F].as_slice(), &bits.to_le_bytes(), &[0]].concat());
        assert_eq!(size_of(&lossless).await, Some((400, 300)));
        let extended = riff(b"VP8X", &[0, 0, 0, 0, 0x8F, 0x01, 0x00, 0x2B, 0x01, 0x00]);
        assert_eq!(size_of(&extended).await, Some((400, 300)));
    }

    #[tokio::test]
    async fn other_formats_and_truncated_headers_have_no_size() {
        assert_eq!(size_of(b"Just text").await, None);
        assert_eq!(size_of(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").await, None);
        assert_eq!(size_of(b"GIF89a\0\0\x01\0").await, None);
        assert_eq!(size_of(b"<svg width=\"10\" height=\"10\"></svg>").await, None);
    }
}
