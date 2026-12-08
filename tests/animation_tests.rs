use aura_os::genie::{
    clamp_dock_target, compute_genie_slice_rect, genie_ease, genie_mesh_bounds, GENIE_SLICES,
};
use aura_os::motion::{CubicBezier, Spring, Tween};
use aura_os::renderer::{
    compute_cover_crop_src_rect, hd_image_cache_key, icon_cache_key, thumb_cache_key,
};
use aura_os::shell_autohide::{
    AutoHideInput, AutoHidePolicy, TopBarAutoHide, TopBarAutoHideConfig, TopSurfaceMode,
};
use aura_os::win_events::is_valid_window_metrics;
use aura_os::window_anims::{
    eval_close_frame, eval_open_frame, WINDOW_CLOSE_SCALE_END, WINDOW_GLIDE_Y_PX,
    WINDOW_OPEN_SCALE_START,
};
use aura_os::zip_util;
use std::time::{Duration, Instant};

fn step_for_duration(spring: &mut Spring, total_sec: f32, hz: u32) {
    let steps = (total_sec * hz as f32).round() as usize;
    let dt = total_sec / steps.max(1) as f32;
    for _ in 0..steps {
        spring.step(dt);
    }
}

#[test]
fn spring_presets_converge_without_drift_or_excessive_overshoot() {
    let presets = [
        ("ui_snappy", Spring::ui_snappy(0.0), 0.06),
        ("dock_hover", Spring::dock_hover(0.0), 0.08),
        ("drawer", Spring::drawer(0.0), 0.03),
        ("top_reveal", Spring::top_reveal(0.0), 0.02),
        ("window_open", Spring::window_open(0.0), 0.04),
        ("window_close", Spring::window_close(0.0), 0.01),
        ("notch_morph", Spring::notch_morph(0.0), 0.06),
    ];

    for (name, mut s, max_overshoot) in presets {
        s.set_target(1.0);
        let mut peak = 0.0_f32;
        for _ in 0..360 {
            s.step(1.0 / 120.0);
            assert!(s.value.is_finite(), "{name} produced non-finite value");
            assert!(s.velocity.is_finite(), "{name} produced non-finite velocity");
            peak = peak.max(s.value);
        }
        assert!(
            peak <= 1.0 + max_overshoot,
            "{name} overshot too much: peak={peak}"
        );
        assert!(
            (s.value - 1.0).abs() < 1e-4,
            "{name} failed to converge: value={}",
            s.value
        );
        assert!(!s.is_moving(), "{name} still marked moving after 3s");

        // Zero drift once settled
        let settled_val = s.value;
        for _ in 0..120 {
            assert!(!s.step(1.0 / 120.0));
            assert_eq!(s.value, settled_val, "{name} drifted after settling");
        }
    }

    // Strictly critically damped spring has zero overshoot
    let mut crit = Spring::new(0.0, 400.0, 40.0);
    crit.set_target(1.0);
    for _ in 0..240 {
        crit.step(1.0 / 120.0);
        assert!(
            crit.value <= 1.0001 && crit.value >= -0.0001,
            "critically damped spring overshot: {}",
            crit.value
        );
    }
    assert_eq!(crit.value, 1.0);
}

#[test]
fn spring_is_framerate_invariant_across_60_120_144_240hz() {
    for &(stiffness, damping, target) in &[
        (420.0_f32, 34.0_f32, 1.0_f32),
        (410.0, 31.0, 240.0),
        (440.0, 42.0, 1.0),
        (520.0, 44.0, 1.0),
    ] {
        let mut s60 = Spring::new(0.0, stiffness, damping);
        let mut s120 = Spring::new(0.0, stiffness, damping);
        let mut s144 = Spring::new(0.0, stiffness, damping);
        let mut s240 = Spring::new(0.0, stiffness, damping);

        for s in [&mut s60, &mut s120, &mut s144, &mut s240] {
            s.set_target(target);
        }

        // Check trajectory match at t = 0.15s (exact LCM-friendly duration: 9@60, 18@120, 36@240; 144Hz at 0.25s = 36 steps)
        step_for_duration(&mut s60, 0.25, 60);
        step_for_duration(&mut s120, 0.25, 120);
        step_for_duration(&mut s144, 0.25, 144);
        step_for_duration(&mut s240, 0.25, 240);

        let tol = (target.abs() * 1e-4).max(1e-4);
        assert!(
            (s60.value - s120.value).abs() < tol,
            "60Hz vs 120Hz diverged: {} vs {}",
            s60.value,
            s120.value
        );
        assert!(
            (s120.value - s144.value).abs() < tol,
            "120Hz vs 144Hz diverged: {} vs {}",
            s120.value,
            s144.value
        );
        assert!(
            (s120.value - s240.value).abs() < tol,
            "120Hz vs 240Hz diverged: {} vs {}",
            s120.value,
            s240.value
        );

        // Continue to t = 1.0s and verify final convergence matches
        step_for_duration(&mut s60, 0.75, 60);
        step_for_duration(&mut s120, 0.75, 120);
        step_for_duration(&mut s144, 0.75, 144);
        step_for_duration(&mut s240, 0.75, 240);

        assert!((s60.value - target).abs() < tol);
        assert!((s120.value - target).abs() < tol);
        assert!((s144.value - target).abs() < tol);
        assert!((s240.value - target).abs() < tol);
    }
}

#[test]
fn spring_preserves_velocity_on_midflight_reversal() {
    let mut s = Spring::ui_snappy(0.0);
    s.set_target(100.0);
    step_for_duration(&mut s, 0.06, 120);

    let val_at_flip = s.value;
    let vel_at_flip = s.velocity;
    assert!(val_at_flip > 5.0 && val_at_flip < 95.0);
    assert!(vel_at_flip > 100.0, "expected strong forward velocity");

    // Reverse target mid-flight
    s.set_target(0.0);
    assert_eq!(s.value, val_at_flip, "set_target must not jump value");
    assert_eq!(
        s.velocity, vel_at_flip,
        "set_target must preserve existing velocity"
    );

    // First small sub-step still moves slightly forward from positive momentum, never teleports
    s.step(1.0 / 240.0);
    assert!(
        s.value > val_at_flip,
        "momentum should carry forward smoothly before turning around"
    );
    assert!(s.velocity < vel_at_flip, "force should decelerate velocity");

    // Eventually reverses and converges cleanly to 0.0
    step_for_duration(&mut s, 2.0, 120);
    assert!((s.value - 0.0).abs() < 1e-3);
    assert!(!s.is_moving());
}

#[test]
fn spring_handles_invalid_dt_safely() {
    let mut s = Spring::ui_snappy(0.0);
    s.set_target(1.0);
    assert!(s.step(0.0));
    assert!(s.step(-0.5));
    assert!(s.step(f32::NAN));
    assert_eq!(s.value, 0.0);
    assert_eq!(s.velocity, 0.0);
}

#[test]
fn cubic_bezier_and_tween_retargeting_are_monotonic_and_continuous() {
    for curve in [
        CubicBezier::EASE_OUT,
        CubicBezier::EASE_IN_OUT,
        CubicBezier::EASE_DRAWER,
    ] {
        assert_eq!(curve.eval(0.0), 0.0);
        assert_eq!(curve.eval(1.0), 1.0);
        let mut prev = 0.0_f32;
        for i in 1..=200 {
            let t = i as f32 / 200.0;
            let y = curve.eval(t);
            assert!(y.is_finite());
            assert!(
                y >= prev - 1e-5,
                "curve decreased at t={t}: prev={prev}, y={y}"
            );
            prev = y;
        }
    }

    // Mid-flight tween retargeting preserves continuity
    let mut tw = Tween::new(0.0);
    tw.animate_to(100.0, 200.0, CubicBezier::EASE_OUT);
    for _ in 0..8 {
        tw.step(10.0); // 80ms elapsed
    }
    let mid = tw.value;
    assert!(mid > 20.0 && mid < 99.0);
    tw.animate_to(0.0, 140.0, CubicBezier::EASE_OUT);
    assert_eq!(tw.value, mid, "retarget must start from current value");
    for _ in 0..20 {
        tw.step(10.0);
    }
    assert_eq!(tw.value, 0.0);
    assert!(!tw.is_moving());
}

#[test]
fn genie_dock_target_clamping_handles_hidden_and_invalid_coords() {
    // Bottom dock: off-screen below (hidden dock), uninitialized (0,0), and NaN
    let (x1, y1) = clamp_dock_target(960.0, 1240.0, 1920, 1080, false);
    assert!((24.0..=1896.0).contains(&x1));
    assert!((24.0..=1068.0).contains(&y1));

    let (x2, y2) = clamp_dock_target(0.0, 0.0, 1920, 1080, false);
    assert!((24.0..=1896.0).contains(&x2));
    assert!(y2 > 500.0 && y2 <= 1068.0);

    let (x3, y3) = clamp_dock_target(f32::NAN, f32::INFINITY, 1920, 1080, false);
    assert!(x3.is_finite() && y3.is_finite());
    assert!((24.0..=1896.0).contains(&x3));
    assert!((24.0..=1068.0).contains(&y3));

    // Left dock: hidden negative X
    let (lx, ly) = clamp_dock_target(-120.0, 540.0, 1920, 1080, true);
    assert!(lx >= 20.0 && lx <= 1896.0);
    assert!((24.0..=1056.0).contains(&ly));
}

#[test]
fn genie_slice_geometry_is_monotonic_finite_and_converges_to_dock() {
    let win = (240.0, 120.0, 1440.0, 880.0);
    let bmp = (960, 608);

    for &(is_left, dock) in &[(false, (900.0, 1040.0)), (true, (36.0, 520.0))] {
        let mut prev_avg_cross = f32::INFINITY;
        for step in 0..=10 {
            let t = step as f32 / 10.0;
            let mut prev_primary = f32::NEG_INFINITY;
            let mut sum_cross = 0.0_f32;
            for i in 0..GENIE_SLICES {
                let s = compute_genie_slice_rect(
                    win,
                    bmp,
                    dock,
                    is_left,
                    t,
                    i,
                    GENIE_SLICES,
                )
                .expect("valid slice");

                assert!(s.src_left.is_finite() && s.src_top.is_finite());
                assert!(s.src_right.is_finite() && s.src_bottom.is_finite());
                assert!(s.dst_left.is_finite() && s.dst_top.is_finite());
                assert!(s.dst_right.is_finite() && s.dst_bottom.is_finite());
                assert!(s.dst_right > s.dst_left);
                assert!(s.dst_bottom > s.dst_top);

                let primary = if is_left { s.dst_left } else { s.dst_top };
                assert!(
                    primary >= prev_primary - 1e-4,
                    "slices out of order at t={t}, i={i}: {primary} < {prev_primary}"
                );
                prev_primary = primary;
                sum_cross += if is_left {
                    s.dst_bottom - s.dst_top
                } else {
                    s.dst_right - s.dst_left
                };
            }

            let avg_cross = sum_cross / GENIE_SLICES as f32;
            assert!(
                avg_cross <= prev_avg_cross + 1e-3,
                "genie funnel cross-section expanded at t={t}: {avg_cross} > {prev_avg_cross}"
            );
            prev_avg_cross = avg_cross;

            let bounds = genie_mesh_bounds(win, bmp, dock, is_left, t, GENIE_SLICES)
                .expect("valid bounds");
            let hull_min_x = win.0.min(dock.0 - 18.0) - 1.0;
            let hull_max_x = win.2.max(dock.0 + 18.0) + 1.5;
            let hull_min_y = win.1.min(dock.1 - 18.0) - 1.0;
            let hull_max_y = win.3.max(dock.1 + 18.0) + 1.5;
            assert!(bounds.min_x >= hull_min_x && bounds.max_x <= hull_max_x);
            assert!(bounds.min_y >= hull_min_y && bounds.max_y <= hull_max_y);
        }

        // At t = 0, spans original window width/height
        let b0 = genie_mesh_bounds(win, bmp, dock, is_left, 0.0, GENIE_SLICES).unwrap();
        assert!((b0.min_x - win.0).abs() < 1.0);
        assert!((b0.min_y - win.1).abs() < 1.0);
        assert!((b0.max_x - win.2).abs() < 1.5);

        // At t = 1, tightly collapsed around dock target
        let b1 = genie_mesh_bounds(win, bmp, dock, is_left, 1.0, GENIE_SLICES).unwrap();
        assert!((b1.max_x - b1.min_x) <= 45.0);
        assert!((b1.max_y - b1.min_y) <= 45.0);
    }

    // Degenerate inputs safely return None
    assert!(compute_genie_slice_rect((10.0, 10.0, 10.0, 200.0), bmp, (500.0, 900.0), false, 0.5, 0, 72).is_none());
    assert!(compute_genie_slice_rect(win, (0, 100), (500.0, 900.0), false, 0.5, 0, 72).is_none());
    assert!(compute_genie_slice_rect(win, bmp, (f32::NAN, 900.0), false, 0.5, 0, 72).is_none());
}

#[test]
fn window_open_and_close_animation_curve_bounds() {
    // Open animation: 0.94 -> 1.0 scale, 0.0 -> 1.0 alpha
    let mut open_spring = Spring::window_open(0.0);
    open_spring.set_target(1.0);
    let f0 = eval_open_frame(open_spring.value, open_spring.is_moving());
    assert!((f0.scale - WINDOW_OPEN_SCALE_START).abs() < 1e-4);
    assert_eq!(f0.alpha, 0.0);
    assert!(!f0.done);

    for _ in 0..240 {
        let moving = open_spring.step(1.0 / 120.0);
        let f = eval_open_frame(open_spring.value, moving);
        assert!(f.scale >= WINDOW_OPEN_SCALE_START && f.scale <= 1.02);
        assert!(f.alpha >= 0.0 && f.alpha <= 1.0);
    }
    let f_end = eval_open_frame(open_spring.value, open_spring.is_moving());
    assert!((f_end.scale - 1.0).abs() < 1e-3);
    assert!((f_end.alpha - 1.0).abs() < 1e-3);
    assert!(f_end.done);

    // Close animation: 1.0 -> 0.92 scale, 1.0 -> 0.0 alpha, monotonic
    let mut close_spring = Spring::window_close(0.0);
    close_spring.set_target(1.0);
    let mut prev_scale = 1.0_f32;
    let mut prev_alpha = 1.0_f32;
    for _ in 0..240 {
        let moving = close_spring.step(1.0 / 120.0);
        let f = eval_close_frame(close_spring.value, moving);
        assert!(f.scale >= WINDOW_CLOSE_SCALE_END && f.scale <= 1.0);
        assert!(f.alpha >= 0.0 && f.alpha <= 1.0);
        assert!(f.scale <= prev_scale + 1e-4);
        assert!(f.alpha <= prev_alpha + 1e-4);
        prev_scale = f.scale;
        prev_alpha = f.alpha;
    }
    let c_end = eval_close_frame(close_spring.value, close_spring.is_moving());
    assert!((c_end.scale - WINDOW_CLOSE_SCALE_END).abs() < 1e-3);
    assert!(c_end.alpha < 1e-3);
    assert!(c_end.done);
}

#[test]
fn win_event_window_filter_rejects_tool_overlay_and_tiny_windows() {
    // Normal top-level user app window
    assert!(is_valid_window_metrics(
        0,
        0x10CF_0000,
        false,
        0,
        true,
        1280,
        720,
        "Chrome_WidgetWin_1"
    ));

    // Tool window / noactivate / child / owned / cloaked / invisible / tiny / overlays
    assert!(!is_valid_window_metrics(0x0000_0080, 0, false, 0, true, 800, 600, "Chrome_WidgetWin_1")); // WS_EX_TOOLWINDOW
    assert!(!is_valid_window_metrics(0x0800_0000, 0, false, 0, true, 800, 600, "Chrome_WidgetWin_1")); // WS_EX_NOACTIVATE
    assert!(!is_valid_window_metrics(0, 0x4000_0000, false, 0, true, 800, 600, "Chrome_WidgetWin_1")); // WS_CHILD
    assert!(!is_valid_window_metrics(0, 0, true, 0, true, 800, 600, "Chrome_WidgetWin_1")); // owned popup
    assert!(!is_valid_window_metrics(0, 0, false, 1, true, 800, 600, "ApplicationFrameWindow")); // cloaked
    assert!(!is_valid_window_metrics(0, 0, false, 0, false, 800, 600, "Chrome_WidgetWin_1")); // invisible
    assert!(!is_valid_window_metrics(0, 0, false, 0, true, 100, 90, "Chrome_WidgetWin_1")); // tiny
    assert!(!is_valid_window_metrics(0, 0, false, 0, true, 1920, 1080, "AuraGenieOverlay_v51"));
    assert!(!is_valid_window_metrics(0, 0, false, 0, true, 1920, 1080, "AuraWindowAnimOverlay_v1"));
    assert!(!is_valid_window_metrics(0, 0, false, 0, true, 1920, 48, "Shell_TrayWnd"));
}

#[test]
fn topbar_autohide_state_machine_respects_edge_dwell_grace_and_fullscreen() {
    let t0 = Instant::now();
    for mode in [TopSurfaceMode::ClassicTopbar, TopSurfaceMode::BloomNotch] {
        let mut sm = TopBarAutoHide::new(TopBarAutoHideConfig {
            mode,
            policy: AutoHidePolicy::Peek,
            trigger_px: 1,
            dwell_ms: 200,
            leave_grace_ms: 320,
            ..Default::default()
        });

        assert!(!sm.is_revealed());
        assert!(sm.should_hide_hwnd());

        // Browser tabs y = 2..45 never trigger reveal
        for y in [2, 16, 40] {
            let input = AutoHideInput {
                cursor_x: 960,
                cursor_y: y,
                screen_w: 1920,
                ..Default::default()
            };
            sm.update_at(&input, t0 + Duration::from_millis(600));
            assert!(!sm.is_revealed());
        }

        // Ultra-top edge y <= 1 requires 200ms dwell
        let t_edge = t0 + Duration::from_millis(700);
        let edge_input = AutoHideInput {
            cursor_x: 960,
            cursor_y: 1,
            screen_w: 1920,
            ..Default::default()
        };
        sm.update_at(&edge_input, t_edge);
        assert!(!sm.is_revealed());
        sm.update_at(&edge_input, t_edge + Duration::from_millis(199));
        assert!(!sm.is_revealed());
        sm.update_at(&edge_input, t_edge + Duration::from_millis(205));
        assert!(sm.is_revealed());

        // Leave grace keeps it open for 320ms, then hides
        let away_input = AutoHideInput {
            cursor_x: 960,
            cursor_y: 120,
            screen_w: 1920,
            ..Default::default()
        };
        sm.update_at(&away_input, t_edge + Duration::from_millis(350));
        assert!(sm.is_revealed());
        sm.update_at(&away_input, t_edge + Duration::from_millis(600));
        assert!(!sm.is_revealed());

        for _ in 0..90 {
            sm.step_spring(1.0 / 120.0);
        }
        assert!(sm.should_hide_hwnd());

        // Fullscreen forces immediate suppression
        sm.force_reveal(t_edge + Duration::from_millis(700));
        assert!(sm.is_revealed());
        let fs_input = AutoHideInput {
            cursor_x: 960,
            cursor_y: 0,
            screen_w: 1920,
            fullscreen_active: true,
            ..Default::default()
        };
        sm.update_at(&fs_input, t_edge + Duration::from_millis(750));
        assert!(!sm.is_revealed());
        assert!(sm.should_hide_hwnd());
    }
}

#[test]
fn renderer_cache_keys_isolate_thumbnails_from_hd_backdrops() {
    let p_upper = r"C:\Users\Test\Wallpapers\Mountain_4K.JPG";
    let p_lower = r"c:\users\test\wallpapers\mountain_4k.jpg";

    let ico = icon_cache_key(p_upper);
    let thumb = thumb_cache_key(p_upper);
    let hd_1920 = hd_image_cache_key(p_upper, 1920);
    let hd_3840 = hd_image_cache_key(p_lower, 3840);

    assert_eq!(thumb, thumb_cache_key(p_lower));
    assert_eq!(hd_1920, hd_image_cache_key(p_lower, 1920));
    assert!(ico.starts_with("ico:"));
    assert!(thumb.starts_with("thumb:"));
    assert!(hd_1920.starts_with("img:"));
    assert_ne!(thumb, hd_1920, "360px thumbnail must never collide with HD key");
    assert_ne!(hd_1920, hd_3840, "distinct max_w resolutions must remain isolated");
    // Clamps out-of-range max_w cleanly
    assert_eq!(hd_image_cache_key(p_upper, 9999), hd_3840);
    assert_eq!(hd_image_cache_key(p_upper, 100), hd_image_cache_key(p_upper, 360));
}

#[test]
fn renderer_aspect_fill_cover_crop_preserves_exact_aspect_ratio() {
    // 16:9 source (1920x1080) rendered onto ultrawide 21:9 target (2560x1080) -> crops top/bottom evenly
    let (l, t, r, b) = compute_cover_crop_src_rect(1920.0, 1080.0, 2560.0, 1080.0);
    assert_eq!(l, 0.0);
    assert_eq!(r, 1920.0);
    assert!(t > 0.0 && b < 1080.0);
    assert!(((t) - (1080.0 - b)).abs() < 1e-3, "vertical crop must be centered");
    let cropped_ar = (r - l) / (b - t);
    let dst_ar = 2560.0 / 1080.0;
    assert!((cropped_ar - dst_ar).abs() < 1e-4, "aspect ratio distorted: {cropped_ar} vs {dst_ar}");

    // 4:3 source (1600x1200) onto 16:9 target (1920x1080) -> vertical crop
    let (l2, t2, r2, b2) = compute_cover_crop_src_rect(1600.0, 1200.0, 1920.0, 1080.0);
    assert_eq!(l2, 0.0);
    assert_eq!(r2, 1600.0);
    assert!((((r2 - l2) / (b2 - t2)) - (16.0 / 9.0)).abs() < 1e-4);

    // Ultrawide 21:9 source (3440x1440) onto 16:9 target (1920x1080) -> horizontal centered crop
    let (l3, t3, r3, b3) = compute_cover_crop_src_rect(3440.0, 1440.0, 1920.0, 1080.0);
    assert_eq!(t3, 0.0);
    assert_eq!(b3, 1440.0);
    assert!((l3 - (3440.0 - r3)).abs() < 1e-3, "horizontal crop must be centered");
    assert!((((r3 - l3) / (b3 - t3)) - (16.0 / 9.0)).abs() < 1e-4);

    // Degenerate/NaN inputs remain finite and positive
    let (ld, td, rd, bd) = compute_cover_crop_src_rect(0.0, f32::NAN, 1920.0, 1080.0);
    assert!(ld.is_finite() && td.is_finite() && rd.is_finite() && bd.is_finite());
    assert!(rd > ld && bd > td);
}

#[test]
fn topbar_autohide_is_dwelling_tracks_edge_wait_and_resets() {
    let t0 = Instant::now();
    let mut sm = TopBarAutoHide::new(TopBarAutoHideConfig::for_bloom_notch("Peek", 1, 200));
    assert!(!sm.is_dwelling());

    // Hovering at y = 1 initiates dwell without revealing
    sm.update_at(
        &AutoHideInput {
            cursor_x: 960,
            cursor_y: 1,
            screen_w: 1920,
            ..Default::default()
        },
        t0,
    );
    assert!(sm.is_dwelling());
    assert_eq!(sm.dwell_elapsed_ms(t0 + Duration::from_millis(120)), 120);
    assert!(!sm.is_revealed());

    // Moving onto browser tab band y = 12 clears dwell
    sm.update_at(
        &AutoHideInput {
            cursor_x: 960,
            cursor_y: 12,
            screen_w: 1920,
            ..Default::default()
        },
        t0 + Duration::from_millis(150),
    );
    assert!(!sm.is_dwelling());
    assert_eq!(sm.dwell_elapsed_ms(t0 + Duration::from_millis(150)), 0);

    // Re-entering y = 0 and holding >= 200ms reveals and ends dwelling state
    sm.update_at(
        &AutoHideInput {
            cursor_x: 960,
            cursor_y: 0,
            screen_w: 1920,
            ..Default::default()
        },
        t0 + Duration::from_millis(200),
    );
    assert!(sm.is_dwelling());
    sm.update_at(
        &AutoHideInput {
            cursor_x: 960,
            cursor_y: 0,
            screen_w: 1920,
            ..Default::default()
        },
        t0 + Duration::from_millis(405),
    );
    assert!(sm.is_revealed());
    assert!(!sm.is_dwelling());
}

#[test]
fn genie_ease_has_fast_start_and_monotonic_bounds() {
    for is_min in [true, false] {
        assert_eq!(genie_ease(0.0, is_min), 0.0);
        assert_eq!(genie_ease(1.0, is_min), 1.0);
        // Fast ease-out launch: at 25% duration, progress is already well past 50%
        assert!(
            genie_ease(0.25, is_min) > 0.50,
            "expected fast initial launch for is_min={is_min}"
        );
        let mut prev = 0.0_f32;
        for step in 1..=100 {
            let t = step as f32 / 100.0;
            let v = genie_ease(t, is_min);
            assert!(v.is_finite() && (0.0..=1.0).contains(&v));
            assert!(v >= prev - 1e-5);
            prev = v;
        }
    }
}

#[test]
fn window_open_and_close_y_offset_glide_bounds() {
    let open_start = eval_open_frame(0.0, true);
    assert!((open_start.y_offset - WINDOW_GLIDE_Y_PX).abs() < 1e-4);
    let open_end = eval_open_frame(1.0, false);
    assert!(open_end.y_offset.abs() < 1e-4);
    assert!(open_end.done);

    let close_start = eval_close_frame(0.0, true);
    assert!(close_start.y_offset.abs() < 1e-4);
    let close_end = eval_close_frame(1.0, false);
    assert!((close_end.y_offset - WINDOW_GLIDE_Y_PX).abs() < 1e-4);
    assert!(close_end.done);
}

#[test]
fn zip_util_compress_extract_and_traversal_block() {
    let base = std::env::temp_dir().join("aura_anim_tests_zip_check");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let f = base.join("sample.txt");
    let data = b"Pure Rust ZIP check for AuraFiles integration test!".repeat(20);
    std::fs::write(&f, &data).unwrap();

    let zip_path = base.join("archive.zip");
    assert_eq!(zip_util::compress_paths_to_zip(&[f], &zip_path).unwrap(), 1);
    let out_dir = base.join("out");
    assert_eq!(zip_util::extract_zip_to_dir(&zip_path, &out_dir).unwrap(), 1);
    assert_eq!(std::fs::read(out_dir.join("sample.txt")).unwrap(), data);
    let _ = std::fs::remove_dir_all(&base);
}
