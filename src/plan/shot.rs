use crate::input::Check;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{Foundation::RECT, Storage::FileSystem::MoveFileW},
    core::HSTRING,
};

pub(crate) const IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const SECURE_DESKTOP: &str = "secure or non-default desktop";

#[derive(Default, PartialEq, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Area {
    #[default]
    Window,
    Screen,
}

pub(crate) struct Shot {
    pub area: Area,
    pub monitor: Option<usize>,
    pub max_side: u32,
    pub allow_unchecked: bool,
    pub path: Option<PathBuf>,
}

#[derive(Default, Serialize)]
pub(crate) struct Picture {
    pub area: Area,
    #[serde(flatten)]
    pub mapping: Mapping,
    pub unchecked: bool,
    #[serde(skip_serializing_if = "crate::input::is_zero")]
    pub popups_missing: usize,
    #[serde(skip_serializing_if = "ms_is_zero")]
    pub ms: u64,
    pub png_bytes: usize,
    pub saved: bool,
    #[serde(skip)]
    pub png: Option<Vec<u8>>,
    pub capture_ms: u64,
    pub redact_ms: u64,
    pub scale_ms: u64,
    pub encode_ms: u64,
    pub save_ms: u64,
}

fn ms_is_zero(ms: &u64) -> bool {
    *ms == 0
}

#[derive(Default, Serialize, Debug, Clone, Copy)]
pub struct Mapping {
    pub origin: [i32; 2],
    pub physical_size: [u32; 2],
    pub image_size: [u32; 2],
    pub scale_x: f64,
    pub scale_y: f64,
}

impl Mapping {
    pub(crate) fn new(r: RECT, max: u32) -> Check<Self> {
        let width = r.right.checked_sub(r.left).ok_or("invalid width")?;
        let height = r.bottom.checked_sub(r.top).ok_or("invalid height")?;
        if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 64_000_000 {
            return Err("empty or oversized capture");
        }
        let (w, h) = (width as u32, height as u32);
        let ratio = (f64::from(max) / f64::from(w.max(h))).min(1.);
        let fit = |n| (f64::from(n) * ratio).round().max(1.) as u32;
        let (x, y) = (fit(w), fit(h));
        Ok(Self {
            origin: [r.left, r.top],
            physical_size: [w, h],
            image_size: [x, y],
            scale_x: f64::from(w) / f64::from(x),
            scale_y: f64::from(h) / f64::from(y),
        })
    }
    /// Pixel-edge coordinates. Round the final sum to nearest, ties away
    /// from zero. At most half a physical pixel per axis within the image.
    pub fn physical(&self, x: f64, y: f64) -> [i32; 2] {
        [
            (f64::from(self.origin[0]) + x * self.scale_x).round() as i32,
            (f64::from(self.origin[1]) + y * self.scale_y).round() as i32,
        ]
    }
    pub fn image(&self, x: i32, y: i32) -> [f64; 2] {
        [
            (f64::from(x) - f64::from(self.origin[0])) / self.scale_x,
            (f64::from(y) - f64::from(self.origin[1])) / self.scale_y,
        ]
    }

    // Mask before filtering so no secret contributes to a kernel. Repeat
    // afterwards with outward rounding so even edge pixels are fully black.
    pub(crate) fn mask(&self, pixels: &mut [u8], r: RECT, scaled: bool) {
        let [w, h] = if scaled {
            self.image_size
        } else {
            self.physical_size
        };
        let range = |a: i32, b: i32, axis: usize, len: u32| {
            let total = u64::from(self.physical_size[axis]);
            let relative = |n: i32| {
                u64::from(n.saturating_sub(self.origin[axis]).max(0) as u32).min(total)
                    * u64::from(len)
            };
            (relative(a) / total) as usize..relative(b).div_ceil(total) as usize
        };
        let x = range(r.left, r.right, 0, w);
        if x.is_empty() {
            return;
        }
        for y in range(r.top, r.bottom, 1, h) {
            let offset = y * w as usize;
            pixels[(offset + x.start) * 4..(offset + x.end) * 4].fill(0);
        }
    }
}

pub(crate) fn filename(name: &str) -> Check<()> {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("").trim_end();
    let device = matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || ["com", "lpt"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
        });
    if device
        || stem.is_empty()
        || !lower.ends_with(".png")
        || name.contains(['/', '\\', ':', '?', '*', '<', '>', '|', '"'])
        || name.chars().any(char::is_control)
    {
        return Err("expected a plain, non-device PNG file name");
    }
    Ok(())
}

pub(crate) fn save(path: &Path, bytes: &[u8], check: impl Fn() -> Check<()>) -> Check<()> {
    check()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| "cannot create shots directory")?;
    }
    // MoveFileW on the same volume fails atomically if the destination
    // exists. std::fs::rename would replace it on Windows.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "clock unavailable")?
        .as_nanos();
    let tmp = path.with_file_name(format!(".pilot-{}-{nonce}.tmp", std::process::id()));
    let mut file = File::create_new(&tmp).map_err(|_| "cannot create temporary PNG")?;
    let written = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let publish = || {
        written.map_err(|_| "cannot write PNG")?;
        check()?;
        // SAFETY: Both paths are live, null-terminated strings throughout.
        unsafe {
            MoveFileW(
                &HSTRING::from(tmp.as_os_str()),
                &HSTRING::from(path.as_os_str()),
            )
        }
        .map_err(|_| "cannot publish PNG (destination exists or inaccessible)")
    };
    let result = publish();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corners_and_rounding() {
        for (x, y, w, h) in [
            (-3812, -201, 3840, 2160),
            (-100, 57, 813, 621),
            (5, -400, 51, 301),
        ] {
            for max in [200, 512, 1568, 4096] {
                let m = Mapping::new(
                    RECT {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    },
                    max,
                )
                .unwrap();
                let [iw, ih] = m.image_size;
                assert!(iw.max(ih) <= max && iw <= w as u32 && ih <= h as u32);
                for a in [x, x + w - 1, x + w] {
                    for b in [y, y + h - 1, y + h] {
                        let [u, v] = m.image(a, b);
                        assert_eq!(m.physical(u, v), [a, b]);
                    }
                }
                for u in 0..=iw {
                    let [a, b] = m.physical(u as f64, ih as f64 / 3.);
                    assert!((a as f64 - x as f64 - u as f64 * m.scale_x).abs() <= 0.500001);
                    assert!((b as f64 - y as f64 - ih as f64 / 3. * m.scale_y).abs() <= 0.500001);
                }
            }
        }
    }

    #[test]
    fn clips_and_rounds_masks_outwards() {
        let m = Mapping::new(
            RECT {
                left: -4,
                top: -2,
                right: 4,
                bottom: 2,
            },
            4,
        )
        .unwrap();
        let r = RECT {
            left: -12,
            top: -1,
            right: -1,
            bottom: 5,
        };
        let mut raw = [255; 8 * 4 * 4];
        m.mask(&mut raw, r, false);
        assert_eq!(raw.iter().filter(|&&b| b == 0).count(), 3 * 3 * 4);
        let mut scaled = [255; 4 * 2 * 4];
        m.mask(&mut scaled, r, true);
        for row in scaled.as_chunks::<16>().0 {
            assert_eq!(&row[..8], &[0; 8]);
            assert_eq!(&row[8..], &[255; 8]);
        }
    }

    #[test]
    fn file_policy_and_atomic_create() {
        for bad in [
            ".png",
            "../a.png",
            r"..\x.png",
            "CON.png",
            "nul.foo.PNG",
            "lpT3.png",
            "COM\u{b9}.png",
            "aux .png",
            "a.png:x.png",
            "a.jpg",
            "x.png.",
            "C:x.png",
        ] {
            assert!(filename(bad).is_err(), "{bad}")
        }
        filename("report.2.PNG").unwrap();
        let dir = PathBuf::from("target").join(format!("test-shots-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("first.png");
        save(&path, b"original", || Ok(())).unwrap();
        assert!(save(&path, b"second", || Ok(())).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original");
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
