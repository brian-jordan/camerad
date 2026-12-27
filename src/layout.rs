//! How the pixels of a published frame are laid out in memory.

use anyhow::{Result, bail, ensure};
use clover_apis::camera::v1::PixelFormat;

/// The layout of every frame on a key. Rows may be padded: readers step
/// through the image by `stride`, not `width`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameLayout {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    /// Bytes from the start of one row to the start of the next. For NV12 it
    /// applies to both planes.
    pub stride: u32,
}

/// One plane of a source image: its bytes and its own row stride.
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: usize,
}

impl FrameLayout {
    /// An NV12 layout with rows padded to a multiple of `row_alignment` bytes.
    pub fn nv12(width: u32, height: u32, row_alignment: u32) -> Result<Self> {
        ensure!(
            width > 0 && height > 0 && width % 2 == 0 && height % 2 == 0,
            "NV12 needs a positive, even width and height, got {width}x{height}"
        );
        ensure!(
            row_alignment.is_power_of_two(),
            "row alignment must be a power of two, got {row_alignment}"
        );
        Ok(Self {
            width,
            height,
            format: PixelFormat::Nv12,
            stride: width.next_multiple_of(row_alignment),
        })
    }

    /// Bytes needed to hold one frame, padding included.
    pub fn size(&self) -> usize {
        let (stride, height) = (self.stride as usize, self.height as usize);
        match self.format {
            // Y plane, then a UV plane of half the rows.
            PixelFormat::Nv12 => stride * height + stride * (height / 2),
            PixelFormat::Bgrx => stride * height,
            PixelFormat::Unspecified => 0,
        }
    }

    /// Copies an image into `dst` in this layout. Each source plane may use
    /// its own stride, which need not match ours.
    pub fn copy_planes(&self, planes: &[Plane<'_>], dst: &mut [u8]) -> Result<()> {
        ensure!(
            self.format == PixelFormat::Nv12,
            "copying {:?} is not supported",
            self.format
        );
        let [y, uv] = planes else {
            bail!("NV12 has 2 planes, got {}", planes.len());
        };
        ensure!(
            dst.len() >= self.size(),
            "destination is {} bytes, frame needs {}",
            dst.len(),
            self.size()
        );
        let stride = self.stride as usize;
        let (height, row_bytes) = (self.height as usize, self.width as usize);
        let (dst_y, dst_uv) = dst[..self.size()].split_at_mut(stride * height);
        copy_plane(y, height, row_bytes, dst_y, stride)?;
        // UV rows are as many bytes as Y rows: one U and one V byte for every
        // two pixels.
        copy_plane(uv, height / 2, row_bytes, dst_uv, stride)
    }
}

fn copy_plane(
    src: &Plane<'_>,
    rows: usize,
    row_bytes: usize,
    dst: &mut [u8],
    dst_stride: usize,
) -> Result<()> {
    ensure!(
        src.stride >= row_bytes,
        "source stride {} is less than a row of {row_bytes} bytes",
        src.stride
    );
    let needed = src.stride * (rows - 1) + row_bytes;
    ensure!(
        src.data.len() >= needed,
        "source plane is {} bytes, needs {needed}",
        src.data.len()
    );
    if src.stride == dst_stride {
        // Same padding: one copy for the whole plane.
        dst[..needed].copy_from_slice(&src.data[..needed]);
    } else {
        for row in 0..rows {
            let (s, d) = (row * src.stride, row * dst_stride);
            dst[d..d + row_bytes].copy_from_slice(&src.data[s..s + row_bytes]);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4x2 NV12 image from a source that pads rows to 8 bytes with 0xEE.
    #[test]
    fn copy_handles_source_padding() {
        let y = [
            1, 2, 3, 4, 0xEE, 0xEE, 0xEE, 0xEE, 5, 6, 7, 8, 0xEE, 0xEE, 0xEE, 0xEE,
        ];
        let uv = [9, 10, 11, 12, 0xEE, 0xEE, 0xEE, 0xEE];
        let planes = [
            Plane {
                data: &y,
                stride: 8,
            },
            Plane {
                data: &uv,
                stride: 8,
            },
        ];

        // Different stride: rows are repacked one by one.
        let packed = FrameLayout::nv12(4, 2, 4).unwrap();
        let mut dst = vec![0; packed.size()];
        packed.copy_planes(&planes, &mut dst).unwrap();
        assert_eq!(dst, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

        // Same stride: each plane is copied in one go.
        let padded = FrameLayout::nv12(4, 2, 8).unwrap();
        let mut dst = vec![0; padded.size()];
        padded.copy_planes(&planes, &mut dst).unwrap();
        assert_eq!(&dst[..4], [1, 2, 3, 4]);
        assert_eq!(&dst[8..12], [5, 6, 7, 8]);
        assert_eq!(&dst[16..20], [9, 10, 11, 12]);
    }
}
