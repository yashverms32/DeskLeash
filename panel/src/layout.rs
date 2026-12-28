//! All positions are signed physical desktop pixels. Scale only distances.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Rect {
    pub fn near(self, [x, y]: [i32; 2], pad: i32) -> bool {
        (self.x - pad..=self.x + self.w + pad).contains(&x)
            && (self.y - pad..=self.y + self.h + pad).contains(&y)
    }
}

#[derive(Clone, Copy)]
pub struct Monitor {
    pub area: Rect,
    pub dpi: u32,
}
impl Monitor {
    fn px(self, n: i32) -> i32 {
        (n as f64 * self.dpi as f64 / 96.).round() as i32
    }
    /// The first free corner in order of preference, and which one it was.
    pub fn card(self, height: i32, avoid: Option<[i32; 2]>) -> Option<(Rect, usize)> {
        (0..4)
            .filter_map(|i| Some((self.corner(height, i)?, i)))
            .find(|(r, _)| avoid.is_none_or(|p| !r.near(p, self.px(24))))
    }
    pub fn corner(self, height: i32, corner: usize) -> Option<Rect> {
        let a = self.area;
        let m = self.px(28);
        let w = self.px(344).min(a.w - 2 * m);
        let h = self.px(height).min(a.h * 7 / 10);
        let left = a.x + m;
        let right = a.x + a.w - w - m;
        let top = a.y + m;
        let bottom = a.y + a.h - h - m;
        let corners = [(right, top), (left, top), (right, bottom), (left, bottom)];
        let (x, y) = *corners.get(corner)?;
        (w > 0 && h > 0).then_some(Rect { x, y, w, h })
    }
    pub fn covers(self, card: Rect, p: [i32; 2]) -> bool {
        card.near(p, self.px(24))
    }
    /// Where the user dragged it, kept whole inside this work area.
    pub fn dragged(self, height: i32, [x, y]: [i32; 2]) -> Option<Rect> {
        let size = self.corner(height, 0)?;
        let a = self.area;
        Some(Rect {
            x: x.clamp(a.x, a.x + a.w - size.w),
            y: y.clamp(a.y, a.y + a.h - size.h),
            ..size
        })
    }
    /// Text at the top center, or at the bottom when the top is needed.
    pub fn notice(self, low: bool) -> Rect {
        let a = self.area;
        let (w, h) = (self.px(720).min(a.w), self.px(48));
        let y = if low {
            a.y + a.h - h - self.px(20)
        } else {
            a.y + self.px(44)
        };
        Rect {
            x: a.x + (a.w - w) / 2,
            y,
            w,
            h,
        }
    }
    pub fn pointer(self, [x, y]: [i32; 2], aim: [i32; 2]) -> (Rect, bool, bool) {
        let a = self.area;
        let (w, h, gap) = (self.px(192), self.px(58), self.px(5));
        let mut left = x.saturating_add(w + gap) > a.x + a.w;
        let mut above = y.saturating_add(h + gap) > a.y + a.h;
        // Some UIA providers use bounding rectangles even for transparent
        // windows. Keep the HWND itself off the target throughout a glide.
        let below = if above {
            y.saturating_sub(h + gap)
        } else {
            y.saturating_add(gap)
        };
        let edge = if left {
            x.saturating_sub(w + gap)
        } else {
            x.saturating_add(gap)
        };
        if aim[0].saturating_sub(edge) >= -1
            && aim[0].saturating_sub(edge) <= w + 1
            && aim[1].saturating_sub(below) >= -1
            && aim[1].saturating_sub(below) <= h + 1
        {
            if y.saturating_sub(h + gap) >= a.y && !above
                || above && y.saturating_add(h + gap) <= a.y + a.h
            {
                above = !above;
            } else {
                left = !left;
            }
        }
        let x = if left {
            x.saturating_sub(w + gap)
        } else {
            x.saturating_add(gap)
        };
        let y = if above {
            y.saturating_sub(h + gap)
        } else {
            y.saturating_add(gap)
        };
        (Rect { x, y, w, h }, left, above)
    }
}
/// A long glide starts and ends gently, so the eye can follow it.
pub fn glide(from: [i32; 2], to: [i32; 2], ms: u128, total: u32) -> [i32; 2] {
    let x = ms.min(total.into()) as f64 / f64::from(total.max(1));
    let t = if ms >= total.into() {
        1.
    } else if total > 200 {
        x * x * (3. - 2. * x)
    } else {
        1. - (1. - x).powi(3)
    };
    std::array::from_fn(|i| (from[i] as f64 * (1. - t) + to[i] as f64 * t).round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    const PRIMARY: Monitor = Monitor {
        area: Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        },
        dpi: 120,
    };
    #[test]
    fn work_area_and_safety_margin() {
        let (card, corner) = PRIMARY.card(900, None).unwrap();
        assert_eq!(corner, 0);
        // A shorter card keeps its corner, also at the bottom.
        let low = PRIMARY.corner(200, 2).unwrap();
        assert_eq!((low.x, low.y, low.h), (1455, 755, 250));
        assert_eq!(
            card,
            Rect {
                x: 1455,
                y: 35,
                w: 430,
                h: 728
            }
        );
        for p in [[1455, 35], [1425, 5], [1800, 600]] {
            assert!(PRIMARY.covers(card, p));
            let (other, corner) = PRIMARY.card(900, Some(p)).unwrap();
            assert_eq!((other.x, corner), (35, 1));
            assert!(!other.near(p, 30));
        }
        assert!(!PRIMARY.covers(card, [1424, 35]));
    }
    #[test]
    fn dragging_keeps_the_card_on_the_screen() {
        let at = |p| {
            let r = PRIMARY.dragged(200, p).unwrap();
            assert_eq!((r.w, r.h), (430, 250));
            (r.x, r.y)
        };
        assert_eq!(at([300, 400]), (300, 400));
        assert_eq!(at([-90, -5]), (0, 0));
        assert_eq!(at([5000, 5000]), (1490, 790));
    }
    #[test]
    fn notice_is_centered_and_has_a_second_place() {
        let (top, low) = (PRIMARY.notice(false), PRIMARY.notice(true));
        assert_eq!((top.x, top.y, top.w, top.h), (510, 55, 900, 60));
        assert_eq!((low.x, low.y), (510, 955));
        assert!(!low.near([960, 80], 24));
    }
    #[test]
    fn pointer_glide_never_covers_a_hit_test() {
        for target in [[1200, 400], [100, 90], [1720, 920]] {
            for total in [120, 400] {
                for t in 0..=total {
                    let at = glide([240, 120], target, t.into(), total);
                    let (r, _, _) = PRIMARY.pointer(at, target);
                    assert!(!r.near(target, 1));
                }
            }
        }
    }
    #[test]
    fn signed_physical_positions_and_flips() {
        let secondary = Monitor {
            area: Rect {
                x: -1680,
                y: -180,
                w: 1680,
                h: 1000,
            },
            dpi: 144,
        };
        let (r, l, u) = secondary.pointer([-1200, -160], [-1200, -160]);
        assert_eq!((r.x, r.y, r.w, l, u), (-1192, -152, 288, false, false));
        let (r, l, u) = secondary.pointer([-1, 819], [-1, 819]);
        assert!(l && u && r.x + r.w < 0 && r.y + r.h < 819);
        assert_eq!(glide([80, 90], [-80, -70], 60, 120), [-60, -50]);
        assert_eq!(glide([80, 90], [-80, -70], 120, 120), [-80, -70]);
        assert_eq!(glide([80, 90], [-80, -70], 200, 400), [0, 10]);
        assert_eq!(glide([80, 90], [-80, -70], 0, 0), [-80, -70]);
    }
}
