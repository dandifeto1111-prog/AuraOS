//! Emil Kowalski Motion & Physics Engine (emil-design-eng + review-animations/STANDARDS.md)
//! - Never ease-in on UI; strong custom cubic-bezier curves only
//! - Interruptible springs that preserve velocity on direction reversal
//! - Asymmetric enter/exit timing (exits always faster than enters)
//! - Zero animation on 100+/day keyboard actions (e.g. Alt+Space instant open)
//! - Instant subsequent tooltips after the first hover in a toolbar/dock group

use std::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct CubicBezier {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl CubicBezier {
    /// Emil Kowalski strong ease-out for UI interactions: cubic-bezier(0.23, 1, 0.32, 1)
    pub const EASE_OUT: Self = Self { x1: 0.23, y1: 1.0, x2: 0.32, y2: 1.0 };
    /// Strong ease-in-out for on-screen morphing / pill sliding: cubic-bezier(0.77, 0, 0.175, 1)
    pub const EASE_IN_OUT: Self = Self { x1: 0.77, y1: 0.0, x2: 0.175, y2: 1.0 };
    /// iOS/macOS drawer curve: cubic-bezier(0.32, 0.72, 0, 1)
    pub const EASE_DRAWER: Self = Self { x1: 0.32, y1: 0.72, x2: 0.0, y2: 1.0 };

    pub fn eval(&self, t: f32) -> f32 {
        let x = t.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        // Solve bezier_x(u) = x via Newton-Raphson with bounded bisection fallback
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        let mut u = x;
        for _ in 0..6 {
            let bx = sample_curve(self.x1, self.x2, u) - x;
            if bx.abs() < 1e-6 {
                return sample_curve(self.y1, self.y2, u);
            }
            if bx < 0.0 {
                lo = lo.max(u);
            } else {
                hi = hi.min(u);
            }
            let dx = sample_curve_deriv(self.x1, self.x2, u);
            if dx.abs() < 1e-5 {
                u = 0.5 * (lo + hi);
            } else {
                let next = u - bx / dx;
                if next <= lo || next >= hi {
                    u = 0.5 * (lo + hi);
                } else {
                    u = next;
                }
            }
        }
        for _ in 0..8 {
            let bx = sample_curve(self.x1, self.x2, u) - x;
            if bx.abs() < 1e-6 {
                break;
            }
            if bx < 0.0 {
                lo = u;
            } else {
                hi = u;
            }
            u = 0.5 * (lo + hi);
        }
        sample_curve(self.y1, self.y2, u)
    }
}

#[inline]
fn sample_curve(p1: f32, p2: f32, t: f32) -> f32 {
    let inv = 1.0 - t;
    3.0 * inv * inv * t * p1 + 3.0 * inv * t * t * p2 + t * t * t
}

#[inline]
fn sample_curve_deriv(p1: f32, p2: f32, t: f32) -> f32 {
    let inv = 1.0 - t;
    3.0 * inv * inv * p1 + 6.0 * inv * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

/// Interruptible physical spring (preserves velocity when target changes mid-flight)
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring {
    pub fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self { value: initial, velocity: 0.0, target: initial, stiffness, damping }
    }

    /// Snappy tactile UI spring (subtle settle, zero excessive bounce)
    pub fn ui_snappy(initial: f32) -> Self {
        Self::new(initial, 420.0, 34.0)
    }

    /// Dock magnification & hover spring (responsive, organic feel)
    pub fn dock_hover(initial: f32) -> Self {
        Self::new(initial, 360.0, 28.0)
    }

    /// Smooth drawer/dock reveal spring
    pub fn drawer(initial: f32) -> Self {
        Self::new(initial, 290.0, 30.0)
    }

    /// Crisp topbar / notch auto-hide reveal spring (fast, near-critically damped)
    pub fn top_reveal(initial: f32) -> Self {
        Self::new(initial, 440.0, 38.0)
    }

    /// Smooth window open scale/opacity spring (subtle organic settle)
    pub fn window_open(initial: f32) -> Self {
        Self::new(initial, 380.0, 32.0)
    }

    /// Snappy window close scale/opacity spring (zero bounce exit)
    pub fn window_close(initial: f32) -> Self {
        Self::new(initial, 520.0, 44.0)
    }

    /// Dynamic Island / Bloom Notch width, height & corner radius morph spring
    pub fn notch_morph(initial: f32) -> Self {
        Self::new(initial, 410.0, 31.0)
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// Advance spring by `dt_sec` seconds using an exact analytical damped harmonic oscillator.
    /// Frame-rate invariant across 60Hz, 120Hz, 144Hz, and 240Hz; preserves velocity on target reversal.
    pub fn step(&mut self, dt_sec: f32) -> bool {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return self.is_moving();
        }
        if !self.is_moving() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        // Cap extreme single-frame stalls (e.g. debugger/sleep) while keeping 60..1000Hz exact.
        let dt = (dt_sec as f64).min(0.1);
        let k = (self.stiffness as f64).max(0.0);
        let c = (self.damping as f64).max(0.0);
        let target = self.target as f64;
        let y0 = (self.value as f64) - target;
        let v0 = self.velocity as f64;

        let (y_next, v_next) = if k <= 1e-9 {
            // Degenerate zero-stiffness viscous drag
            if c <= 1e-9 {
                (y0 + v0 * dt, v0)
            } else {
                let e = (-c * dt).exp();
                (y0 + v0 * (1.0 - e) / c, v0 * e)
            }
        } else {
            let gamma = 0.5 * c;
            let disc = gamma * gamma - k;
            if disc < -1e-9 {
                // Underdamped oscillator
                let wd = (-disc).sqrt();
                let decay = (-gamma * dt).exp();
                let (sin_w, cos_w) = (wd * dt).sin_cos();
                let a = y0;
                let b = (v0 + gamma * y0) / wd;
                let y = decay * (a * cos_w + b * sin_w);
                let v = decay * (v0 * cos_w - ((gamma * v0 + k * y0) / wd) * sin_w);
                (y, v)
            } else if disc <= 1e-9 {
                // Critically damped oscillator
                let decay = (-gamma * dt).exp();
                let b = v0 + gamma * y0;
                let y = decay * (y0 + b * dt);
                let v = decay * (v0 - gamma * b * dt);
                (y, v)
            } else {
                // Overdamped oscillator
                let sqrt_d = disc.sqrt();
                let r1 = -gamma + sqrt_d;
                let r2 = -gamma - sqrt_d;
                let c2 = (v0 - r1 * y0) / (r2 - r1);
                let c1 = y0 - c2;
                let e1 = (r1 * dt).exp();
                let e2 = (r2 * dt).exp();
                let y = c1 * e1 + c2 * e2;
                let v = c1 * r1 * e1 + c2 * r2 * e2;
                (y, v)
            }
        };

        self.value = (target + y_next) as f32;
        self.velocity = v_next as f32;

        if !self.is_moving() {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    pub fn is_moving(&self) -> bool {
        (self.value - self.target).abs() >= 0.0012 || self.velocity.abs() >= 0.004
    }
}

/// Interruptible duration-based tween with asymmetric enter/exit support
#[derive(Debug, Clone, Copy)]
pub struct Tween {
    pub value: f32,
    start: f32,
    target: f32,
    elapsed_ms: f32,
    duration_ms: f32,
    curve: CubicBezier,
    active: bool,
}

impl Tween {
    pub fn new(initial: f32) -> Self {
        Self {
            value: initial,
            start: initial,
            target: initial,
            elapsed_ms: 0.0,
            duration_ms: 180.0,
            curve: CubicBezier::EASE_OUT,
            active: false,
        }
    }

    /// Retargets seamlessly from current value without restarting from zero
    pub fn animate_to(&mut self, target: f32, duration_ms: f32, curve: CubicBezier) {
        if (self.target - target).abs() < 0.0005 && self.active {
            return;
        }
        if (self.value - target).abs() < 0.0005 {
            self.value = target;
            self.target = target;
            self.active = false;
            return;
        }
        if duration_ms <= 0.5 {
            self.snap(target);
            return;
        }
        self.start = self.value;
        self.target = target;
        self.elapsed_ms = 0.0;
        self.duration_ms = duration_ms;
        self.curve = curve;
        self.active = true;
    }

    pub fn snap(&mut self, val: f32) {
        self.value = val;
        self.start = val;
        self.target = val;
        self.elapsed_ms = self.duration_ms;
        self.active = false;
    }

    pub fn step(&mut self, dt_ms: f32) -> bool {
        if !self.active {
            return false;
        }
        if !dt_ms.is_finite() || dt_ms <= 0.0 {
            return self.active;
        }
        self.elapsed_ms += dt_ms.min(100.0);
        let t = (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        let eased = self.curve.eval(t);
        self.value = self.start + (self.target - self.start) * eased;
        if t >= 1.0 {
            self.value = self.target;
            self.active = false;
            false
        } else {
            true
        }
    }

    pub fn is_moving(&self) -> bool {
        self.active
    }

    pub fn target(&self) -> f32 {
        self.target
    }
}

/// Emil Kowalski Tooltip Group: 380ms delay on first hover, 0ms instant when hopping adjacent items
#[derive(Debug, Clone)]
pub struct TooltipGroup {
    pub active_id: Option<String>,
    pub text: String,
    pub anchor_x: f32,
    pub anchor_y: f32,
    hover_start: Option<Instant>,
    last_shown: Option<Instant>,
    pub visible: bool,
}

impl Default for TooltipGroup {
    fn default() -> Self {
        Self {
            active_id: None,
            text: String::new(),
            anchor_x: 0.0,
            anchor_y: 0.0,
            hover_start: None,
            last_shown: None,
            visible: false,
        }
    }
}

impl TooltipGroup {
    pub fn on_hover(&mut self, id: &str, text: &str, x: f32, y: f32) {
        let now = Instant::now();
        let recently_open = self
            .last_shown
            .map(|t| now.duration_since(t).as_millis() < 450)
            .unwrap_or(false);

        if self.active_id.as_deref() != Some(id) {
            self.active_id = Some(id.to_string());
            self.text = text.to_string();
            self.anchor_x = x;
            self.anchor_y = y;
            self.hover_start = Some(now);
            if self.visible || recently_open {
                self.visible = true;
                self.last_shown = Some(now);
            }
        } else {
            self.anchor_x = x;
            self.anchor_y = y;
            if !self.visible {
                if let Some(st) = self.hover_start {
                    if now.duration_since(st).as_millis() >= 360 {
                        self.visible = true;
                        self.last_shown = Some(now);
                    }
                }
            } else {
                self.last_shown = Some(now);
            }
        }
    }

    pub fn clear(&mut self) {
        if self.visible {
            self.last_shown = Some(Instant::now());
        }
        self.active_id = None;
        self.hover_start = None;
        self.visible = false;
    }
}
