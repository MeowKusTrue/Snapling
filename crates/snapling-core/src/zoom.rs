//! Smooth auto-zoom camera for screen recording: zooms to clicks, follows the cursor.

const PAN: f32 = 0.25;
const ZOOM: f32 = 0.4;
const IDLE: f32 = 2.5;
const DEAD: f32 = 0.6;
const STILL: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub struct Camera {
    area: (f32, f32),
    level: f32,
    zoom: f32,
    target: f32,
    at: (f32, f32),
    to: (f32, f32),
    cursor: (f32, f32),
    active: f32,
    last: Option<f32>,
}

impl Camera {
    pub fn new(area: (f32, f32), level: f32) -> Self {
        let mid = (area.0 / 2.0, area.1 / 2.0);
        Self {
            area,
            level: if level.is_finite() {
                level.clamp(1.25, 4.0)
            } else {
                2.0
            },
            zoom: 1.0,
            target: 1.0,
            at: mid,
            to: mid,
            cursor: mid,
            active: 0.0,
            last: None,
        }
    }

    fn clamp(&self, c: (f32, f32), zoom: f32) -> (f32, f32) {
        let (hw, hh) = (self.area.0 / zoom / 2.0, self.area.1 / zoom / 2.0);
        (
            c.0.clamp(hw, self.area.0 - hw),
            c.1.clamp(hh, self.area.1 - hh),
        )
    }

    fn tick(&mut self, now: f32) -> f32 {
        let dt = self.last.map_or(0.0, |l| (now - l).max(0.0));
        self.last = Some(now);
        dt
    }

    fn follow(&mut self, cursor: (f32, f32)) {
        let (hw, hh) = (
            self.area.0 / self.target / 2.0 * DEAD,
            self.area.1 / self.target / 2.0 * DEAD,
        );
        self.to.0 += (cursor.0 - self.to.0 - hw).max(0.0) + (cursor.0 - self.to.0 + hw).min(0.0);
        self.to.1 += (cursor.1 - self.to.1 - hh).max(0.0) + (cursor.1 - self.to.1 + hh).min(0.0);
    }

    fn finish(&mut self, dt: f32) -> View {
        self.to = self.clamp(self.to, self.target);
        let (kp, kz) = (1.0 - (-dt / PAN).exp(), 1.0 - (-dt / ZOOM).exp());
        self.zoom += (self.target - self.zoom) * kz;
        self.at.0 += (self.to.0 - self.at.0) * kp;
        self.at.1 += (self.to.1 - self.at.1) * kp;
        let c = self.clamp(self.at, self.zoom);
        let (w, h) = (self.area.0 / self.zoom, self.area.1 / self.zoom);
        View {
            x: (c.0 - w / 2.0).clamp(0.0, self.area.0 - w),
            y: (c.1 - h / 2.0).clamp(0.0, self.area.1 - h),
            w,
            h,
        }
    }

    /// `now` in seconds on any steady clock; points in area pixels.
    pub fn update(&mut self, now: f32, cursor: (f32, f32), click: Option<(f32, f32)>) -> View {
        let dt = self.tick(now);
        if (cursor.0 - self.cursor.0).hypot(cursor.1 - self.cursor.1) > STILL {
            self.cursor = cursor;
            self.active = now;
        }
        if let Some(c) = click {
            self.target = self.level;
            self.to = c;
            self.active = now;
        } else if self.target > 1.0 {
            if now - self.active > IDLE {
                self.target = 1.0;
                self.to = (self.area.0 / 2.0, self.area.1 / 2.0);
            } else {
                self.follow(cursor);
            }
        }
        self.finish(dt)
    }

    /// For a finished recording: zoomed while `on` (towards `cursor` when it turns on, then
    /// following it), full view otherwise.
    pub fn drive(&mut self, now: f32, cursor: (f32, f32), on: bool) -> View {
        let dt = self.tick(now);
        if !on {
            self.target = 1.0;
            self.to = (self.area.0 / 2.0, self.area.1 / 2.0);
        } else if self.target == 1.0 {
            self.target = self.level;
            self.to = cursor;
        } else {
            self.follow(cursor);
        }
        self.finish(dt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        cam: &mut Camera,
        from: f32,
        secs: f32,
        cursor: (f32, f32),
        click: Option<(f32, f32)>,
    ) -> View {
        let mut v = cam.update(from, cursor, click);
        for i in 1..=(secs * 60.0) as u32 {
            v = cam.update(from + i as f32 / 60.0, cursor, None);
            assert!(v.x >= 0.0 && v.y >= 0.0 && v.x + v.w <= 1920.01 && v.y + v.h <= 1080.01);
        }
        v
    }

    #[test]
    fn idle_is_full_area() {
        let mut c = Camera::new((1920.0, 1080.0), 2.0);
        let v = run(&mut c, 0.0, 2.0, (500.0, 500.0), None);
        assert_eq!(
            v,
            View {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0
            }
        );
    }

    #[test]
    fn click_zooms_then_returns() {
        let mut c = Camera::new((1920.0, 1080.0), 2.0);
        let v = run(&mut c, 0.0, 2.0, (1800.0, 1000.0), Some((1800.0, 1000.0)));
        assert!((v.w - 960.0).abs() < 5.0);
        assert!(v.x <= 1800.0 && 1800.0 <= v.x + v.w && v.y <= 1000.0 && 1000.0 <= v.y + v.h);
        assert!((v.w / v.h - 1920.0 / 1080.0).abs() < 1e-3);
        let v = run(&mut c, 2.0, 6.0, (1800.0, 1000.0), None);
        assert!((v.w - 1920.0).abs() < 2.0);
    }

    #[test]
    fn drive_zooms_while_on_and_returns() {
        let mut c = Camera::new((1920.0, 1080.0), 2.0);
        let mut v = c.drive(0.0, (1800.0, 1000.0), true);
        for i in 1..=120 {
            v = c.drive(i as f32 / 60.0, (1800.0, 1000.0), true);
        }
        assert!((v.w - 960.0).abs() < 5.0);
        for i in 121..=360 {
            v = c.drive(i as f32 / 60.0, (1800.0, 1000.0), false);
        }
        assert!((v.w - 1920.0).abs() < 2.0);
    }

    #[test]
    fn cursor_pans_zoomed_view() {
        let mut c = Camera::new((1920.0, 1080.0), 2.0);
        run(&mut c, 0.0, 1.0, (400.0, 300.0), Some((400.0, 300.0)));
        let mut v = c.update(1.1, (400.0, 300.0), None);
        for i in 0..60 {
            v = c.update(1.1 + i as f32 / 60.0, (700.0 + i as f32 * 5.0, 300.0), None);
        }
        assert!(v.x > 100.0 && 995.0 < v.x + v.w);
    }
}
