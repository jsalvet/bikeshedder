//! Development helpers (feature `dev`): a tiny script runner that drives the UI and
//! saves offscreen screenshots, so the app can be checked without screen access.
//! While a script runs the window stays hidden (see `headless` in main.rs);
//! `BIKESHEDDER_SHOW=1` shows it. `click` and `hover` draw a frame first, since a
//! hidden window only draws when asked.
//!
//! BIKESHEDDER_SCRIPT=path.txt — one command per line:
//!   wait <ms> | shot <file.png> | scroll <row> | next-file | search <text> | find <text>
//!   files <query> | open <relative path> <line> | def <relative path> <line> <col>
//!   film <frames> <prefix> | usages <relative path> <line> <col> | comment <row|general> | sending [draft] | type <text> | key <keystroke> | frames | quit
//!   hover <x> <y> | viewed <relative path> | smooth <frames> <px> | swipe <frames> <px> [hold]
//!   noise <0-4> (set the noise level and open its popover)
//! Draw once (`shot`) before navigating: a hidden window lays out only when drawn.

use super::app::ReviewApp;
use gpui::*;
use std::time::Duration;

pub fn run_script(window: AnyWindowHandle, app: WeakEntity<ReviewApp>, cx: &mut App) {
    let Ok(path) = std::env::var("BIKESHEDDER_SCRIPT") else {
        return;
    };
    let Ok(script) = std::fs::read_to_string(&path) else {
        return;
    };
    cx.spawn(async move |cx| {
        for line in script.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
            let arg = arg.to_string();
            eprintln!("[script] {line}");
            match cmd {
                "wait" => cx.background_executor().timer(Duration::from_millis(arg.parse().unwrap_or(500))).await,
                "shot" => {
                    // Draw explicitly: macOS stops display-link frames for hidden windows.
                    // Draw twice so animations that start on first paint can settle.
                    for _ in 0..2 {
                        let _ = window.update(cx, |_, window, cx| {
                            let t = window.draw(cx);
                            t.clear(cx);
                        });
                        cx.background_executor().timer(Duration::from_millis(500)).await;
                    }
                    let _ = window.update(cx, |_, window, _| match window.render_to_image() {
                        Ok(img) => {
                            if let Err(e) = img.save(&arg) {
                                eprintln!("[script] save failed: {e}");
                            }
                        }
                        Err(e) => eprintln!("[script] render failed: {e}"),
                    });
                }
                // `snap <path>`: one frame as it is right now, to catch something mid-motion.
                "snap" => {
                    let _ = window.update(cx, |_, window, cx| {
                        draw_for_input(window, cx);
                        if let Err(e) = window.render_to_image().and_then(|img| Ok(img.save(&arg)?)) {
                            eprintln!("[script] snap failed: {e}");
                        }
                    });
                }
                // `film <frames> <prefix>`: draw a frame every 8 ms and save each as
                // <prefix>-NN.png, to follow a motion frame by frame.
                "film" => {
                    let (n, prefix) = arg.split_once(' ').unwrap_or(("30", "frame"));
                    for i in 0..n.parse::<usize>().unwrap_or(30) {
                        let _ = window.update(cx, |_, window, cx| {
                            draw_for_input(window, cx);
                            let path = format!("{prefix}-{i:02}.png");
                            if let Err(e) = window.render_to_image().and_then(|img| Ok(img.save(&path)?)) {
                                eprintln!("[script] film failed: {e}");
                            }
                        });
                        cx.background_executor().timer(Duration::from_millis(8)).await;
                    }
                }
                "wait-lsp" => {
                    // Poll until every started language server is ready (or give up after the given seconds).
                    let limit: u64 = arg.parse().unwrap_or(300);
                    for _ in 0..limit * 2 {
                        let ready = app.update(cx, |a, _| a.servers_loading().is_empty()).unwrap_or(true);
                        if ready {
                            break;
                        }
                        cx.background_executor().timer(Duration::from_millis(500)).await;
                    }
                    let s = app.update(cx, |a, _| format!("{:?}", a.servers.iter().map(|s| (s.name(), s.status.clone())).collect::<Vec<_>>())).unwrap_or_default();
                    eprintln!("[script] lsp status: {s}");
                }
                "smooth" => {
                    // Simulate trackpad scrolling: <frames> steps of <px> pixels, one per 8ms.
                    let mut it = arg.split_whitespace();
                    let frames: usize = it.next().and_then(|x| x.parse().ok()).unwrap_or(600);
                    let step: f32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(30.);
                    let view = app.update(cx, |a, _| a.active_view()).ok().flatten();
                    if let Some(view) = view {
                        // Draw each frame explicitly and time it (independent of window visibility).
                        let mut times = Vec::with_capacity(frames);
                        for _ in 0..frames {
                            let _ = view.update(cx, |v, cx| {
                                v.scroll_by(px(step));
                                cx.notify();
                            });
                            let _ = window.update(cx, |_, window, cx| {
                                let start = std::time::Instant::now();
                                let t = window.draw(cx);
                                t.clear(cx);
                                times.push(start.elapsed().as_secs_f64() * 1000.);
                            });
                            cx.background_executor().timer(Duration::from_millis(1)).await;
                        }
                        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
                        let pct = |p: f64| times[((times.len() - 1) as f64 * p) as usize];
                        let over = times.iter().filter(|t| **t > 8.33).count();
                        eprintln!(
                            "[script] frame draw ms: p50 {:.2}  p95 {:.2}  p99 {:.2}  max {:.2}  frames>8.33ms: {over}/{}",
                            pct(0.5), pct(0.95), pct(0.99), pct(1.0), times.len()
                        );
                    }
                }
                // `swipe <frames> <px>`: a two-finger sideways swipe, <px> per frame (positive goes
                // back), each frame drawn and timed like `smooth`; then the release.
                "swipe" => {
                    let mut it = arg.split_whitespace();
                    let frames: usize = it.next().and_then(|x| x.parse().ok()).unwrap_or(120);
                    let step: f32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(8.);
                    // `hold`: keep the fingers down (no release), to screenshot mid-swipe.
                    let hold = it.next() == Some("hold");
                    let at = point(px(700.), px(400.));
                    let ev = |phase, dx: f32| PlatformInput::Scroll(ScrollEvent { position: at, delta: ScrollDelta::Pixels(point(px(dx), px(0.))), touch_phase: phase, ..Default::default() });
                    let _ = window.update(cx, |_, window, cx| {
                        window.dispatch_event(ev(TouchPhase::Started, 0.), cx);
                    });
                    let mut times = Vec::with_capacity(frames);
                    for _ in 0..frames {
                        let _ = window.update(cx, |_, window, cx| {
                            window.dispatch_event(ev(TouchPhase::Moved, step), cx);
                            let start = std::time::Instant::now();
                            let t = window.draw(cx);
                            t.clear(cx);
                            times.push(start.elapsed().as_secs_f64() * 1000.);
                        });
                        cx.background_executor().timer(Duration::from_millis(1)).await;
                    }
                    if !hold {
                        let _ = window.update(cx, |_, window, cx| {
                            window.dispatch_event(ev(TouchPhase::Ended, 0.), cx);
                        });
                    }
                    let first = times.first().copied().unwrap_or(0.);
                    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let pct = |p: f64| times[((times.len() - 1) as f64 * p) as usize];
                    let over = times.iter().filter(|t| **t > 8.33).count();
                    eprintln!(
                        "[script] swipe frame draw ms: first {:.2}  p50 {:.2}  p95 {:.2}  p99 {:.2}  max {:.2}  frames>8.33ms: {over}/{}",
                        first, pct(0.5), pct(0.95), pct(0.99), pct(1.0), times.len()
                    );
                }
                // `hover X Y`: move the mouse there (window coordinates), for hover cards.
                "hover" => {
                    let mut xy = arg.split_whitespace().filter_map(|n| n.parse::<f32>().ok());
                    if let (Some(x), Some(y)) = (xy.next(), xy.next()) {
                        let _ = window.update(cx, |_, window, cx| {
                            draw_for_input(window, cx);
                            let event = MouseMoveEvent { position: point(px(x), px(y)), pressed_button: None, modifiers: Modifiers::default() };
                            window.dispatch_event(PlatformInput::MouseMove(event), cx);
                        });
                    }
                }
                // `scroll X Y DY`: one wheel step of DY pixels at X Y (negative scrolls down).
                "scroll" => {
                    let mut it = arg.split_whitespace().filter_map(|n| n.parse::<f32>().ok());
                    if let (Some(x), Some(y), Some(dy)) = (it.next(), it.next(), it.next()) {
                        let _ = window.update(cx, |_, window, cx| {
                            draw_for_input(window, cx);
                            let event = ScrollEvent { position: point(px(x), px(y)), delta: ScrollDelta::Pixels(point(px(0.), px(dy))), ..Default::default() };
                            window.dispatch_event(PlatformInput::Scroll(event), cx);
                        });
                    }
                }
                // `click X Y`: press and release the left button there (window coordinates).
                "click" => {
                    let mut xy = arg.split_whitespace().filter_map(|n| n.parse::<f32>().ok());
                    if let (Some(x), Some(y)) = (xy.next(), xy.next()) {
                        let position = point(px(x), px(y));
                        let _ = window.update(cx, |_, window, cx| {
                            draw_for_input(window, cx);
                            let down = MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false };
                            window.dispatch_event(PlatformInput::MouseDown(down), cx);
                            let up = MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 };
                            window.dispatch_event(PlatformInput::MouseUp(up), cx);
                        });
                    }
                }
                // `reveal <path>`: scroll Changes to that file's header.
                "reveal" => {
                    let view = app.update(cx, |a, _| a.changes_view.clone()).ok().flatten();
                    if let Some(view) = view {
                        let _ = view.update(cx, |v, cx| v.reveal_file(&arg, cx));
                    }
                }
                "quit" => {
                    let _ = cx.update(|cx| cx.quit());
                }
                "noise" => {
                    let level = crate::classify::Level::from_index(arg.parse().unwrap_or(3));
                    let _ = window.update(cx, |_, window, cx| {
                        let Ok(sidebar) = app.update(cx, |a, cx| {
                            a.set_noise(level, cx);
                            a.sidebar.clone()
                        }) else { return };
                        sidebar.update(cx, |s, cx| s.toggle_noise_popover(window, cx));
                    });
                }
                "key" => {
                    let _ = window.update(cx, |_, window, cx| {
                        let parsed = Keystroke::parse_with_os(&arg, cx.platform_info().os).ok();
                        if let Some(k) = parsed {
                            window.dispatch_keystroke(k, cx);
                        }
                    });
                }
                "type" => {
                    let _ = window.update(cx, |_, window, cx| {
                        for ch in arg.chars() {
                            let s = if ch == ' ' { "space".to_string() } else { ch.to_string() };
                            let parsed = Keystroke::parse_with_os(&s, OperatingSystem::Mac).ok();
                            if let Some(mut k) = parsed {
                                k.key_char = Some(ch.to_string());
                                window.dispatch_keystroke(k, cx);
                            }
                        }
                    });
                }
                _ => {
                    let _ = window.update(cx, |_, window, cx| {
                        let _ = app.update(cx, |app, cx| app.dev_command(cmd, &arg, window, cx));
                    });
                }
            }
            cx.background_executor().timer(Duration::from_millis(50)).await;
        }
    })
    .detach();
}

/// Mouse events are hit-tested against the last drawn frame. A hidden window gets
/// no display-link frames, so without this a click before the first `shot` (or
/// after the layout changed) would hit nothing or a stale position.
fn draw_for_input(window: &mut gpui::Window, cx: &mut gpui::App) {
    window.draw(cx).clear(cx);
}
