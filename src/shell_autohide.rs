//! Pure-logic, unit-testable Auto-Hide State Machine for BOTH Classic Topbar and Bloom Notch.
//!
//! Guarantees:
//! - Ultra-top-edge trigger (`cy <= trigger_px`, default `1`, clamped `1..=2`) + deliberate dwell
//!   delay (default `200ms`) so traversing browser tabs (`y = 2..45px`) NEVER triggers accidental pop-out.
//! - Horizontal scoping around screen center in Bloom Notch mode; full screen width in Classic Topbar.
//! - Leave-grace hysteresis (`320ms`) once revealed so moving to controls/buttons feels solid.
//! - Instant keep-open while an interactive panel/menu or fresh notification banner is active.
//! - `should_hide_hwnd()` returns `true` when tucked away and reveal spring <= `0.02` so `main.rs`
//!   can `SW_HIDE` the window completely with zero click-blocking transparent air.

use crate::motion::Spring;
use std::time::{Duration, Instant};

pub const DEFAULT_TRIGGER_PX: i32 = 1;
pub const DEFAULT_DWELL_MS: u32 = 200;
pub const DEFAULT_LEAVE_GRACE_MS: u32 = 320;
pub const DEFAULT_HIDE_THRESHOLD: f32 = 0.02;
pub const DEFAULT_BLOOM_HALF_WIDTH_PX: i32 = 220;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopSurfaceMode {
    ClassicTopbar,
    BloomNotch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoHidePolicy {
    /// Always visible unless suppressed by fullscreen.
    Fixed,
    /// Visible on desktop, auto-hides when a window covers the desktop.
    Smart,
    /// Hidden by default; reveals only on ultra-top-edge dwell, open panel, or active banner.
    Peek,
}

impl AutoHidePolicy {
    pub fn from_bloom_mode(mode: &str) -> Self {
        match mode.trim().to_ascii_lowercase().as_str() {
            "fixed" => Self::Fixed,
            "smart" => Self::Smart,
            _ => Self::Peek,
        }
    }

    pub fn from_topbar_auto_hide(auto_hide: bool) -> Self {
        if auto_hide {
            Self::Peek
        } else {
            Self::Fixed
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TopBarAutoHideConfig {
    pub mode: TopSurfaceMode,
    pub policy: AutoHidePolicy,
    /// Ultra-top-edge trigger band in pixels (clamped to `1..=2`).
    pub trigger_px: i32,
    /// Continuous dwell time in ms required at top edge before revealing (default `200`).
    pub dwell_ms: u32,
    /// Leave-grace hysteresis in ms after cursor leaves an already-revealed bar/notch (default `320`).
    pub leave_grace_ms: u32,
    /// Reveal spring threshold at or below which `should_hide_hwnd()` is `true` (default `0.02`).
    pub hide_threshold: f32,
    /// Horizontal half-width around screen center for `BloomNotch` edge trigger (default `220`).
    pub bloom_notch_half_width_px: i32,
}

impl Default for TopBarAutoHideConfig {
    fn default() -> Self {
        Self {
            mode: TopSurfaceMode::BloomNotch,
            policy: AutoHidePolicy::Peek,
            trigger_px: DEFAULT_TRIGGER_PX,
            dwell_ms: DEFAULT_DWELL_MS,
            leave_grace_ms: DEFAULT_LEAVE_GRACE_MS,
            hide_threshold: DEFAULT_HIDE_THRESHOLD,
            bloom_notch_half_width_px: DEFAULT_BLOOM_HALF_WIDTH_PX,
        }
    }
}

impl TopBarAutoHideConfig {
    pub fn sanitized(mut self) -> Self {
        self.trigger_px = self.trigger_px.clamp(1, 2);
        self.dwell_ms = self.dwell_ms.clamp(80, 1000);
        self.hide_threshold = if self.hide_threshold.is_finite() {
            self.hide_threshold.clamp(0.005, 0.15)
        } else {
            DEFAULT_HIDE_THRESHOLD
        };
        self.bloom_notch_half_width_px = self.bloom_notch_half_width_px.max(120);
        self
    }

    pub fn for_bloom_notch(bloom_notch_mode: &str, trigger_px: i32, dwell_ms: u32) -> Self {
        Self {
            mode: TopSurfaceMode::BloomNotch,
            policy: AutoHidePolicy::from_bloom_mode(bloom_notch_mode),
            trigger_px,
            dwell_ms,
            ..Self::default()
        }
        .sanitized()
    }

    pub fn for_classic_topbar(auto_hide: bool, trigger_px: i32, dwell_ms: u32) -> Self {
        Self {
            mode: TopSurfaceMode::ClassicTopbar,
            policy: AutoHidePolicy::from_topbar_auto_hide(auto_hide),
            trigger_px,
            dwell_ms,
            ..Self::default()
        }
        .sanitized()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AutoHideInput {
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub screen_w: i32,
    pub fullscreen_active: bool,
    pub panel_open: bool,
    pub banner_active: bool,
    /// True when the cursor is hovering inside an ALREADY-REVEALED bar/notch surface.
    /// Never initiates a reveal from hidden state!
    pub cursor_inside_surface: bool,
    pub on_desktop: bool,
    pub desktop_covered: bool,
    /// Optional per-frame override for Bloom notch horizontal trigger half-width (0 = use config).
    pub bloom_trigger_half_w: i32,
}

#[derive(Debug, Clone)]
pub struct TopBarAutoHide {
    config: TopBarAutoHideConfig,
    pub reveal: Spring,
    revealed: bool,
    fullscreen_suppressed: bool,
    top_edge_since: Option<Instant>,
    leave_grace_until: Option<Instant>,
}

impl TopBarAutoHide {
    pub fn new(config: TopBarAutoHideConfig) -> Self {
        let cfg = config.sanitized();
        let start_visible = matches!(cfg.policy, AutoHidePolicy::Fixed | AutoHidePolicy::Smart);
        // Critically damped reveal spring (zeta ~= 1.0): snappy ~180ms settle, zero bounce
        let reveal = Spring::new(if start_visible { 1.0 } else { 0.0 }, 440.0, 42.0);
        Self {
            config: cfg,
            reveal,
            revealed: start_visible,
            fullscreen_suppressed: false,
            top_edge_since: None,
            leave_grace_until: None,
        }
    }

    pub fn config(&self) -> &TopBarAutoHideConfig {
        &self.config
    }

    pub fn set_config(&mut self, config: TopBarAutoHideConfig) {
        self.config = config.sanitized();
        if matches!(self.config.policy, AutoHidePolicy::Fixed) && !self.fullscreen_suppressed {
            self.revealed = true;
            self.reveal.snap(1.0);
        }
    }

    pub fn is_revealed(&self) -> bool {
        self.revealed
    }

    pub fn reveal_value(&self) -> f32 {
        self.reveal.value.clamp(0.0, 1.0)
    }

    pub fn is_animating(&self) -> bool {
        self.reveal.is_moving()
    }

    /// True while the cursor is actively dwelling on the ultra-top edge awaiting reveal.
    pub fn is_dwelling(&self) -> bool {
        self.top_edge_since.is_some() && !self.revealed
    }

    pub fn dwell_elapsed_ms(&self, now: Instant) -> u64 {
        self.top_edge_since
            .map(|since| now.saturating_duration_since(since).as_millis() as u64)
            .unwrap_or(0)
    }

    /// True once tucked away and reveal spring has settled <= `hide_threshold` (default `0.02`),
    /// or immediately when suppressed by a fullscreen app.
    pub fn should_hide_hwnd(&self) -> bool {
        self.fullscreen_suppressed
            || (!self.revealed && self.reveal.value <= self.config.hide_threshold)
    }

    pub fn force_reveal(&mut self, now: Instant) {
        if self.fullscreen_suppressed {
            return;
        }
        self.revealed = true;
        self.reveal.set_target(1.0);
        self.leave_grace_until = Some(now + Duration::from_millis(self.config.leave_grace_ms as u64));
    }

    pub fn force_hide_immediate(&mut self) {
        self.revealed = false;
        self.top_edge_since = None;
        self.leave_grace_until = None;
        self.reveal.snap(0.0);
    }

    pub fn is_cursor_at_top_edge(&self, input: &AutoHideInput) -> bool {
        let trigger_px = self.config.trigger_px.clamp(1, 2);
        if input.cursor_y < 0 || input.cursor_y > trigger_px {
            return false;
        }
        if input.screen_w <= 0 {
            return true;
        }
        match self.config.mode {
            TopSurfaceMode::ClassicTopbar => input.cursor_x >= 0 && input.cursor_x <= input.screen_w,
            TopSurfaceMode::BloomNotch => {
                let half_w = if input.bloom_trigger_half_w > 0 {
                    input.bloom_trigger_half_w
                } else {
                    self.config.bloom_notch_half_width_px
                };
                (input.cursor_x - input.screen_w / 2).abs() <= half_w
            }
        }
    }

    pub fn update(&mut self, input: &AutoHideInput) -> bool {
        self.update_at(input, Instant::now())
    }

    /// Deterministic state update using caller-provided `now`.
    /// Returns `true` if logical `revealed` state changed.
    pub fn update_at(&mut self, input: &AutoHideInput, now: Instant) -> bool {
        let prev_revealed = self.revealed;

        if input.fullscreen_active {
            self.fullscreen_suppressed = true;
            self.top_edge_since = None;
            self.leave_grace_until = None;
            self.revealed = false;
            self.reveal.set_target(0.0);
            return prev_revealed;
        }
        self.fullscreen_suppressed = false;

        let policy_keep_open = match self.config.policy {
            AutoHidePolicy::Fixed => true,
            AutoHidePolicy::Smart => input.on_desktop && !input.desktop_covered,
            AutoHidePolicy::Peek => false,
        };
        let instant_keep_open = policy_keep_open || input.panel_open || input.banner_active;

        let top_edge_hit = self.is_cursor_at_top_edge(input);
        if top_edge_hit {
            if self.top_edge_since.is_none() {
                self.top_edge_since = Some(now);
            }
        } else {
            self.top_edge_since = None;
        }

        let dwell_satisfied = self
            .top_edge_since
            .map(|since| now.saturating_duration_since(since).as_millis() >= self.config.dwell_ms as u128)
            .unwrap_or(false);

        let grace_dur = Duration::from_millis(self.config.leave_grace_ms as u64);

        let next_revealed = if self.revealed {
            if top_edge_hit || input.cursor_inside_surface {
                self.leave_grace_until = Some(now + grace_dur);
                true
            } else if instant_keep_open {
                true
            } else if self.leave_grace_until.map(|until| now < until).unwrap_or(false) {
                true
            } else {
                self.leave_grace_until = None;
                false
            }
        } else if instant_keep_open || dwell_satisfied {
            if top_edge_hit {
                self.leave_grace_until = Some(now + grace_dur);
            }
            true
        } else {
            false
        };

        self.revealed = next_revealed;
        self.reveal.set_target(if next_revealed { 1.0 } else { 0.0 });
        next_revealed != prev_revealed
    }

    pub fn step_spring(&mut self, dt_sec: f32) -> bool {
        self.reveal.step(dt_sec)
    }

    /// Maps reveal `[0.0..1.0]` to Bloom notch Y offset `[hidden_y..0.0]`.
    pub fn bloom_notch_y_offset(&self, hidden_y: f32) -> f32 {
        (1.0 - self.reveal_value()) * hidden_y
    }

    /// Maps reveal `[0.0..1.0]` to Classic Topbar Y offset `[-bar_height..0.0]`.
    pub fn topbar_y_offset(&self, bar_height: f32) -> f32 {
        -(1.0 - self.reveal_value()) * bar_height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step_to_settle(sm: &mut TopBarAutoHide, steps: usize) {
        for _ in 0..steps {
            sm.step_spring(1.0 / 60.0);
        }
    }

    #[test]
    fn y_2_to_45_never_triggers_reveal_classic_and_bloom() {
        let t0 = Instant::now();
        for mode in [TopSurfaceMode::ClassicTopbar, TopSurfaceMode::BloomNotch] {
            let mut sm = TopBarAutoHide::new(TopBarAutoHideConfig {
                mode,
                policy: AutoHidePolicy::Peek,
                trigger_px: 1,
                dwell_ms: 200,
                ..Default::default()
            });
            assert!(!sm.is_revealed());
            assert!(sm.should_hide_hwnd());

            for y in 2..=45 {
                for dt_ms in [0u64, 150, 300, 1000] {
                    let input = AutoHideInput {
                        cursor_x: 960,
                        cursor_y: y,
                        screen_w: 1920,
                        // Even if a caller mistakenly reports inside_surface while hidden,
                        // hovering y=2..45 must NEVER initiate reveal!
                        cursor_inside_surface: y <= 34,
                        ..Default::default()
                    };
                    sm.update_at(&input, t0 + Duration::from_millis(dt_ms));
                    assert!(
                        !sm.is_revealed(),
                        "mode {:?} falsely revealed at y={} dt={}ms",
                        mode,
                        y,
                        dt_ms
                    );
                    assert!(sm.should_hide_hwnd());
                    assert_eq!(sm.reveal_value(), 0.0);
                }
            }
        }
    }

    #[test]
    fn y_le_1_requires_full_dwell_and_resets_if_cursor_leaves_early() {
        let t0 = Instant::now();
        let mut sm = TopBarAutoHide::new(TopBarAutoHideConfig::for_bloom_notch("Peek", 1, 200));

        // Enter y = 1 at t = 0
        sm.update_at(
            &AutoHideInput {
                cursor_x: 960,
                cursor_y: 1,
                screen_w: 1920,
                ..Default::default()
            },
            t0,
        );
        assert!(!sm.is_revealed());

        // Still hidden at 199ms
        sm.update_at(
            &AutoHideInput {
                cursor_x: 960,
                cursor_y: 0,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(199),
        );
        assert!(!sm.is_revealed());

        // Brief slip to y = 2 at 200ms resets dwell timer before reaching 200ms continuous?
        // Test resetting at 150ms first:
        let mut sm2 = TopBarAutoHide::new(TopBarAutoHideConfig::for_classic_topbar(true, 1, 200));
        sm2.update_at(
            &AutoHideInput {
                cursor_x: 400,
                cursor_y: 1,
                screen_w: 1920,
                ..Default::default()
            },
            t0,
        );
        sm2.update_at(
            &AutoHideInput {
                cursor_x: 400,
                cursor_y: 2,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(150),
        );
        sm2.update_at(
            &AutoHideInput {
                cursor_x: 400,
                cursor_y: 1,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(180),
        );
        // Only 100ms since re-entry at 180ms -> must still be hidden at 280ms
        sm2.update_at(
            &AutoHideInput {
                cursor_x: 400,
                cursor_y: 1,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(280),
        );
        assert!(!sm2.is_revealed());

        // Full 200ms dwell from 180ms -> 380ms reveals!
        sm2.update_at(
            &AutoHideInput {
                cursor_x: 400,
                cursor_y: 0,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(380),
        );
        assert!(sm2.is_revealed());
        step_to_settle(&mut sm2, 40);
        assert!((sm2.reveal_value() - 1.0).abs() < 0.01);
        assert!(!sm2.should_hide_hwnd());
    }

    #[test]
    fn trigger_px_is_clamped_to_1_to_2() {
        let t0 = Instant::now();
        let mut sm_zero = TopBarAutoHide::new(TopBarAutoHideConfig::for_classic_topbar(true, 0, 200));
        assert_eq!(sm_zero.config().trigger_px, 1);
        sm_zero.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 2,
                screen_w: 1920,
                ..Default::default()
            },
            t0,
        );
        sm_zero.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 2,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(400),
        );
        assert!(!sm_zero.is_revealed());

        let mut sm_high = TopBarAutoHide::new(TopBarAutoHideConfig::for_classic_topbar(true, 25, 200));
        assert_eq!(sm_high.config().trigger_px, 2);
        // y = 3 still ignored because clamped to 2
        sm_high.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 3,
                screen_w: 1920,
                ..Default::default()
            },
            t0,
        );
        sm_high.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 3,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(400),
        );
        assert!(!sm_high.is_revealed());

        // y = 2 reveals when trigger_px = 2
        sm_high.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 2,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(450),
        );
        sm_high.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 2,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(650),
        );
        assert!(sm_high.is_revealed());
    }

    #[test]
    fn bloom_horizontally_scoped_while_classic_is_full_width() {
        let t0 = Instant::now();
        let mut bloom = TopBarAutoHide::new(TopBarAutoHideConfig::for_bloom_notch("Peek", 1, 200));
        // Far-left corner at y=0 must NOT reveal Bloom notch
        bloom.update_at(
            &AutoHideInput {
                cursor_x: 50,
                cursor_y: 0,
                screen_w: 1920,
                ..Default::default()
            },
            t0,
        );
        bloom.update_at(
            &AutoHideInput {
                cursor_x: 50,
                cursor_y: 0,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(500),
        );
        assert!(!bloom.is_revealed());

        // Classic topbar at far-left y=0 DOES reveal after dwell
        let mut classic = TopBarAutoHide::new(TopBarAutoHideConfig::for_classic_topbar(true, 1, 200));
        classic.update_at(
            &AutoHideInput {
                cursor_x: 50,
                cursor_y: 0,
                screen_w: 1920,
                ..Default::default()
            },
            t0,
        );
        classic.update_at(
            &AutoHideInput {
                cursor_x: 50,
                cursor_y: 0,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(200),
        );
        assert!(classic.is_revealed());
    }

    #[test]
    fn leave_grace_prevents_flicker_and_tucks_to_sw_hide() {
        let t0 = Instant::now();
        let mut sm = TopBarAutoHide::new(TopBarAutoHideConfig::for_classic_topbar(true, 1, 200));

        // Reveal via edge dwell
        sm.update_at(
            &AutoHideInput {
                cursor_x: 800,
                cursor_y: 0,
                screen_w: 1920,
                ..Default::default()
            },
            t0,
        );
        sm.update_at(
            &AutoHideInput {
                cursor_x: 800,
                cursor_y: 0,
                screen_w: 1920,
                ..Default::default()
            },
            t0 + Duration::from_millis(200),
        );
        assert!(sm.is_revealed());
        step_to_settle(&mut sm, 40);

        // Move down onto topbar buttons (y=20)
        let t_in = t0 + Duration::from_millis(250);
        sm.update_at(
            &AutoHideInput {
                cursor_x: 800,
                cursor_y: 20,
                screen_w: 1920,
                cursor_inside_surface: true,
                ..Default::default()
            },
            t_in,
        );
        assert!(sm.is_revealed());

        // Briefly leave to y=40 -> grace (320ms) keeps it visible without flicker
        sm.update_at(
            &AutoHideInput {
                cursor_x: 800,
                cursor_y: 40,
                screen_w: 1920,
                cursor_inside_surface: false,
                ..Default::default()
            },
            t_in + Duration::from_millis(120),
        );
        assert!(sm.is_revealed());

        sm.update_at(
            &AutoHideInput {
                cursor_x: 800,
                cursor_y: 40,
                screen_w: 1920,
                cursor_inside_surface: false,
                ..Default::default()
            },
            t_in + Duration::from_millis(319),
        );
        assert!(sm.is_revealed());

        // Returning inside before grace expires keeps it open seamlessly
        let t_back = t_in + Duration::from_millis(250);
        sm.update_at(
            &AutoHideInput {
                cursor_x: 800,
                cursor_y: 18,
                screen_w: 1920,
                cursor_inside_surface: true,
                ..Default::default()
            },
            t_back,
        );
        assert!(sm.is_revealed());

        // Now leave permanently and let 320ms expire
        sm.update_at(
            &AutoHideInput {
                cursor_x: 800,
                cursor_y: 120,
                screen_w: 1920,
                cursor_inside_surface: false,
                ..Default::default()
            },
            t_back + Duration::from_millis(320),
        );
        assert!(!sm.is_revealed());

        // Spring settles -> should_hide_hwnd becomes true
        step_to_settle(&mut sm, 50);
        assert!(sm.should_hide_hwnd());
        assert_eq!(sm.reveal_value(), 0.0);
    }

    #[test]
    fn open_panel_and_banner_keep_visible_immediately() {
        let t0 = Instant::now();
        let mut sm = TopBarAutoHide::new(TopBarAutoHideConfig::for_bloom_notch("Peek", 1, 200));
        assert!(!sm.is_revealed());

        // Panel opens while cursor is far away -> reveals immediately
        sm.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 600,
                screen_w: 1920,
                panel_open: true,
                ..Default::default()
            },
            t0,
        );
        assert!(sm.is_revealed());

        // Banner active keeps it visible after panel closes
        sm.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 600,
                screen_w: 1920,
                panel_open: false,
                banner_active: true,
                ..Default::default()
            },
            t0 + Duration::from_secs(5),
        );
        assert!(sm.is_revealed());

        // Once both close and cursor is away, it tucks back away
        sm.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 600,
                screen_w: 1920,
                panel_open: false,
                banner_active: false,
                ..Default::default()
            },
            t0 + Duration::from_secs(6),
        );
        assert!(!sm.is_revealed());
    }

    #[test]
    fn fullscreen_suppresses_and_smart_respects_open_apps_vs_classic_fixed() {
        let t0 = Instant::now();
        let mut sm = TopBarAutoHide::new(TopBarAutoHideConfig::for_bloom_notch("Smart", 1, 200));

        // On desktop -> visible immediately
        assert!(sm.is_revealed());
        sm.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 500,
                screen_w: 1920,
                on_desktop: true,
                desktop_covered: false,
                ..Default::default()
            },
            t0,
        );
        assert!(sm.is_revealed());

        // Floating open app (not even maximized: desktop_covered = false, on_desktop = false) -> auto-hides Bloom!
        sm.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 20,
                screen_w: 1920,
                on_desktop: false,
                desktop_covered: false,
                ..Default::default()
            },
            t0 + Duration::from_millis(400),
        );
        assert!(!sm.is_revealed());

        // Closing/minimizing all apps returns to desktop -> reveals Bloom automatically!
        sm.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 500,
                screen_w: 1920,
                on_desktop: true,
                desktop_covered: false,
                ..Default::default()
            },
            t0 + Duration::from_millis(450),
        );
        assert!(sm.is_revealed());

        // Maximized app (desktop_covered = true) also hides Bloom Smart
        sm.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 20,
                screen_w: 1920,
                on_desktop: false,
                desktop_covered: true,
                ..Default::default()
            },
            t0 + Duration::from_millis(900),
        );
        assert!(!sm.is_revealed());

        // Classic Fixed topbar stays visible over maximized apps; only true fullscreen hides it
        let mut fixed = TopBarAutoHide::new(TopBarAutoHideConfig::for_classic_topbar(false, 1, 200));
        fixed.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 500,
                screen_w: 1920,
                on_desktop: false,
                desktop_covered: true,
                fullscreen_active: false,
                ..Default::default()
            },
            t0,
        );
        assert!(fixed.is_revealed());
        fixed.update_at(
            &AutoHideInput {
                cursor_x: 500,
                cursor_y: 0,
                screen_w: 1920,
                fullscreen_active: true,
                panel_open: true,
                ..Default::default()
            },
            t0 + Duration::from_millis(50),
        );
        assert!(!fixed.is_revealed());
        assert!(fixed.should_hide_hwnd());
    }
}
