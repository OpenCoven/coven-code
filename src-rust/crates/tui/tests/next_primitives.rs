//! Next presentation primitives: Brand roles, color modes, glyph fallback,
//! reduced motion and presentation-only settings.
//!
//! Golden snapshots live in `tests/golden/next/`. Regenerate after a
//! deliberate presentation change and review every changed file:
//!
//! ```text
//! UPDATE_GOLDENS=1 cargo test -p claurst-tui --test next_primitives
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use claurst_core::appearance::{ColorChoice, NextAppearanceSettings};
use claurst_core::config::{Config, Settings};
use claurst_core::cost::CostTracker;
use claurst_core::keybindings::{UserBinding, UserKeybindings, KEYBINDINGS_SCHEMA_VERSION};
use claurst_core::types::Message;
use claurst_tui::app::App;
use claurst_tui::next::primitives::{self, Mark, Status};
use claurst_tui::next::style::{
    canvas, contrast_ratio, paint, xterm256_rgb, Appearance, ColorMode, Glyphs, Motion, Role,
    Scheme, ALL_ROLES,
};
use claurst_tui::next::{key_conflict_notices, KeyHints, NextPresentation};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

const MODES: [(ColorMode, &str); 4] = [
    (ColorMode::TrueColor, "truecolor"),
    (ColorMode::Ansi256, "256"),
    (ColorMode::Ansi16, "16"),
    (ColorMode::NoColor, "none"),
];

fn appearance(color: ColorMode, glyphs: Glyphs) -> Appearance {
    Appearance {
        color,
        scheme: Scheme::Dark,
        glyphs,
        motion: Motion::Full,
    }
}

/// Every primitive, in one column.
fn gallery(appearance: &Appearance, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![
        primitives::header(appearance, "preview"),
        primitives::breadcrumbs(appearance, &["coven-code", "session", "tools"]),
        primitives::transcript_label(appearance, "you"),
        primitives::tool_row(appearance, "Bash", Status::Pending, "running", false),
        primitives::tool_row(appearance, "Read", Status::Evidence, "done", true),
        primitives::list_item(appearance, "Resume last session", true),
        primitives::list_item(appearance, "Start fresh", false),
        primitives::status_message(appearance, Status::Verified, "verified", "receipt 7f3a"),
        primitives::inspector_title(appearance, "Diff"),
        primitives::diff_line(appearance, false, "let total = 1;"),
        primitives::diff_line(appearance, true, "let total = 2;"),
        primitives::rule(appearance, width),
    ];
    lines.extend(primitives::composer(appearance, "draft text"));
    lines.extend(primitives::confirmation(
        appearance,
        "Run cargo test?",
        &[('y', "Allow once"), ('n', "Deny")],
        1,
        true,
    ));
    lines.extend(primitives::error_recovery(
        appearance,
        "provider unavailable",
        "Retry with /account status",
    ));
    lines
}

fn render(lines: Vec<Line<'static>>, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| frame.render_widget(Paragraph::new(lines), frame.area()))
        .expect("draw");
    terminal.backend().buffer().clone()
}

fn text_of(buffer: &Buffer) -> String {
    let width = usize::from(buffer.area.width);
    buffer
        .content
        .chunks(width)
        .map(|row| {
            let line: String = row.iter().map(|cell| cell.symbol()).collect();
            format!("{}\n", line.trim_end())
        })
        .collect()
}

fn styles_of(buffer: &Buffer) -> String {
    let mut legend: Vec<String> = Vec::new();
    let mut map = String::new();
    let width = usize::from(buffer.area.width);
    for row in buffer.content.chunks(width) {
        for cell in row {
            let key = format!("fg={:?} bg={:?} mod={:?}", cell.fg, cell.bg, cell.modifier);
            let index = legend.iter().position(|k| *k == key).unwrap_or_else(|| {
                legend.push(key);
                legend.len() - 1
            });
            map.push(char::from(
                b"abcdefghijklmnopqrstuvwxyz0123456789"[index.min(35)],
            ));
        }
        map.push('\n');
    }
    map.push_str("--- legend ---\n");
    for (index, key) in legend.iter().enumerate() {
        map.push_str(&format!(
            "{} {key}\n",
            char::from(b"abcdefghijklmnopqrstuvwxyz0123456789"[index.min(35)])
        ));
    }
    map
}

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/next")
        .join(name)
}

fn assert_golden(name: &str, actual: &str) {
    let path = golden(name);
    if std::env::var_os("UPDATE_GOLDENS").is_some() {
        fs::create_dir_all(path.parent().expect("golden dir")).expect("create golden dir");
        fs::write(&path, actual).expect("write golden");
        return;
    }
    let expected = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "missing golden {}: {error}\nregenerate with: UPDATE_GOLDENS=1 cargo test -p claurst-tui --test next_primitives",
            path.display()
        )
    });
    assert_eq!(expected, actual, "golden {} drifted", path.display());
}

#[test]
fn primitive_gallery_matches_goldens_across_glyph_sets_sizes_and_color_modes() {
    for (glyphs, glyph_name) in [(Glyphs::Unicode, "unicode"), (Glyphs::Ascii, "ascii")] {
        for (width, height) in [(40u16, 18u16), (80, 18)] {
            let look = appearance(ColorMode::TrueColor, glyphs);
            let buffer = render(gallery(&look, width), width, height);
            assert_golden(
                &format!("gallery_{glyph_name}_{width}x{height}.txt"),
                &text_of(&buffer),
            );
        }
    }
    for (mode, name) in MODES {
        let look = appearance(mode, Glyphs::Unicode);
        let buffer = render(gallery(&look, 80), 80, 18);
        assert_golden(
            &format!("gallery_{name}_80x18.styles.txt"),
            &styles_of(&buffer),
        );
    }
}

#[test]
fn brand_contrast_pairs_meet_their_profile_minimums() {
    for scheme in [Scheme::Dark, Scheme::Light] {
        let bg = canvas(scheme);
        // oc-text 7:1; muted and subtle 4.5:1 on oc-bg.
        for (role, minimum) in [
            (Role::Text, 7.0),
            (Role::TextMuted, 4.5),
            (Role::TextSubtle, 4.5),
        ] {
            let ratio = contrast_ratio(paint(role, scheme).fg, bg);
            assert!(
                ratio >= minimum,
                "{role:?} {scheme:?}: {ratio:.2} < {minimum}"
            );
        }
        // Filled pairs: on-action/action, status text/bg, selection.
        for role in [
            Role::Action,
            Role::Selection,
            Role::Verified,
            Role::Pending,
            Role::Blocked,
            Role::Evidence,
        ] {
            let pair = paint(role, scheme);
            let ratio = contrast_ratio(pair.fg, pair.bg.expect("filled role"));
            assert!(ratio >= 4.5, "{role:?} {scheme:?}: {ratio:.2}");
        }
        // Text-bearing foreground roles drawn on the canvas.
        for role in [
            Role::Focus,
            Role::Link,
            Role::Presence,
            Role::DiffAdded,
            Role::DiffRemoved,
            Role::Sensitive,
        ] {
            let ratio = contrast_ratio(paint(role, scheme).fg, bg);
            assert!(ratio >= 4.5, "{role:?} {scheme:?}: {ratio:.2}");
        }
        // The identity accent marks, it never carries body text: 3:1.
        let identity = contrast_ratio(paint(Role::Identity, scheme).fg, bg);
        assert!(identity >= 3.0, "Identity {scheme:?}: {identity:.2}");
    }
}

/// One row per role that carries text or a mark: what it is read against and
/// the measured ratio in each color mode that has known colors.
fn contrast_rows() -> String {
    let measure = |role: Role, scheme: Scheme, mode: ColorMode| -> f64 {
        match mode {
            ColorMode::TrueColor => {
                let pair = paint(role, scheme);
                contrast_ratio(pair.fg, pair.bg.unwrap_or_else(|| canvas(scheme)))
            }
            _ => {
                let look = Appearance {
                    color: mode,
                    scheme,
                    glyphs: Glyphs::Unicode,
                    motion: Motion::Full,
                };
                let style = look.style(role);
                let rgb = |color: Option<Color>| match color {
                    Some(Color::Indexed(index)) => Some(xterm256_rgb(index)),
                    _ => None,
                };
                let page = xterm256_rgb(claurst_tui::next::style::nearest_xterm256(canvas(scheme)));
                contrast_ratio(
                    rgb(style.fg).expect("an indexed foreground"),
                    rgb(style.bg).unwrap_or(page),
                )
            }
        }
    };
    let mut rows = String::from(
        "| Role | Read against | Truecolor dark | Truecolor light | 256 dark | 256 light |\n\
         |---|---|---:|---:|---:|---:|\n",
    );
    for role in ALL_ROLES {
        if role == Role::Border {
            continue;
        }
        let against = if paint(role, Scheme::Dark).bg.is_some() {
            "its own fill"
        } else {
            "the canvas"
        };
        rows.push_str(&format!(
            "| {role:?} | {against} | {:.2} | {:.2} | {:.2} | {:.2} |\n",
            measure(role, Scheme::Dark, ColorMode::TrueColor),
            measure(role, Scheme::Light, ColorMode::TrueColor),
            measure(role, Scheme::Dark, ColorMode::Ansi256),
            measure(role, Scheme::Light, ColorMode::Ansi256),
        ));
    }
    rows
}

#[test]
fn the_contrast_record_matches_what_next_draws() {
    const BEGIN: &str = "<!-- measured: begin -->\n";
    const END: &str = "<!-- measured: end -->";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/tui-v2/contrast.md");
    let document = fs::read_to_string(&path).expect("the contrast record exists");
    let start = document.find(BEGIN).expect("begin marker") + BEGIN.len();
    let end = document.find(END).expect("end marker");
    let rows = contrast_rows();
    if std::env::var_os("UPDATE_GOLDENS").is_some() {
        let updated = format!("{}{rows}{}", &document[..start], &document[end..]);
        fs::write(&path, updated).expect("write the record");
        return;
    }
    assert_eq!(
        &document[start..end],
        rows,
        "regenerate with: UPDATE_GOLDENS=1 cargo test -p claurst-tui --test next_primitives"
    );
}

#[test]
fn xterm256_approximations_keep_every_text_bearing_role_legible() {
    let indexed = |color: Option<Color>, role: Role| match color {
        Some(Color::Indexed(index)) => xterm256_rgb(index),
        other => panic!("{role:?} should resolve to an indexed color, got {other:?}"),
    };
    for scheme in [Scheme::Dark, Scheme::Light] {
        let look = Appearance {
            color: ColorMode::Ansi256,
            scheme,
            glyphs: Glyphs::Unicode,
            motion: Motion::Full,
        };
        let canvas_rgb = xterm256_rgb(claurst_tui::next::style::nearest_xterm256(canvas(scheme)));
        for role in ALL_ROLES {
            let style = look.style(role);
            let fg = indexed(style.fg, role);
            // Filled roles are read against their own fill, the rest against
            // the canvas; the identity mark and borders are not text.
            let bg = match style.bg {
                Some(bg) => indexed(Some(bg), role),
                None => canvas_rgb,
            };
            let minimum = match role {
                Role::Identity => 3.0,
                Role::Border => continue,
                _ => 4.5,
            };
            let ratio = contrast_ratio(fg, bg);
            assert!(
                ratio >= minimum,
                "{role:?} {scheme:?}: {ratio:.2} < {minimum}"
            );
        }
    }
}

#[test]
fn no_color_mode_emits_no_color_and_keeps_meaning_in_text_and_attributes() {
    let look = appearance(ColorMode::NoColor, Glyphs::Unicode);
    for role in ALL_ROLES {
        let style = look.style(role);
        assert_eq!(style.fg, None, "{role:?}");
        assert_eq!(style.bg, None, "{role:?}");
    }
    let buffer = render(gallery(&look, 80), 80, 18);
    for cell in &buffer.content {
        assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset));
    }
    let text = text_of(&buffer);
    for word in ["running", "done", "verified", "error"] {
        assert!(text.contains(word), "{word} missing:\n{text}");
    }
    // Selection survives without color: marker and reverse video.
    assert!(text.contains("› Resume last session"), "{text}");
}

#[test]
fn ascii_glyphs_never_emit_non_ascii_cells() {
    for (mode, _) in MODES {
        let look = appearance(mode, Glyphs::Ascii);
        let text = text_of(&render(gallery(&look, 80), 80, 18));
        assert!(text.is_ascii(), "{mode:?}:\n{text}");
        assert!(text.contains("> Resume last session"), "{text}");
        assert!(text.contains("[ok] verified"), "{text}");
    }
    assert!(primitives::activity(&appearance(ColorMode::NoColor, Glyphs::Ascii), 3).is_ascii());
}

#[test]
fn status_is_never_conveyed_by_color_alone() {
    for glyphs in [Glyphs::Unicode, Glyphs::Ascii] {
        for status in [
            Status::Verified,
            Status::Pending,
            Status::Blocked,
            Status::Evidence,
        ] {
            let look = appearance(ColorMode::NoColor, glyphs);
            let text: String = primitives::status_label(&look, status, "word")
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            let mark = match status {
                Status::Verified => Mark::Verified,
                Status::Pending => Mark::Pending,
                Status::Blocked => Mark::Blocked,
                Status::Evidence => Mark::Evidence,
            };
            assert_eq!(text, format!("{} word", mark.glyph(glyphs)));
        }
        // Every status, and the plain separator, has its own shape.
        let shapes: Vec<&str> = [
            Mark::Verified,
            Mark::Pending,
            Mark::Blocked,
            Mark::Evidence,
            Mark::Separator,
        ]
        .iter()
        .map(|mark| mark.glyph(glyphs))
        .collect();
        let unique: std::collections::BTreeSet<&str> = shapes.iter().copied().collect();
        assert_eq!(unique.len(), shapes.len(), "{shapes:?}");

        let look = appearance(ColorMode::NoColor, glyphs);
        let diff = |added| -> String {
            primitives::diff_line(&look, added, "x")
                .spans
                .iter()
                .map(|span| span.content.to_string())
                .collect()
        };
        assert_eq!((diff(true).as_str(), diff(false).as_str()), ("+x", "-x"));
    }
}

#[test]
fn reduced_motion_activity_is_static_and_full_motion_is_bounded() {
    let mut reduced = appearance(ColorMode::TrueColor, Glyphs::Unicode);
    reduced.motion = Motion::Reduced;
    let first = primitives::activity(&reduced, 0);
    assert!((0..200).all(|frame| primitives::activity(&reduced, frame) == first));

    let full = appearance(ColorMode::TrueColor, Glyphs::Unicode);
    let frames: Vec<&str> = (0..64)
        .map(|frame| primitives::activity(&full, frame))
        .collect();
    let changes = frames.windows(2).filter(|pair| pair[0] != pair[1]).count();
    assert!(
        changes <= 64 / 8,
        "indicator changed {changes} times in 64 frames"
    );
    let distinct: std::collections::HashSet<_> = frames.iter().collect();
    assert!(distinct.len() <= 4);
}

fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        vars.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    }
}

#[test]
fn appearance_resolution_follows_settings_then_environment() {
    let auto = NextAppearanceSettings::default();
    let resolve = |vars: &[(&str, &str)]| Appearance::resolve(&auto, false, env(vars));

    assert_eq!(
        resolve(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")]).color,
        ColorMode::NoColor
    );
    // An empty NO_COLOR does not count as set.
    assert_eq!(
        resolve(&[
            ("NO_COLOR", ""),
            ("COLORTERM", "truecolor"),
            ("COLORFGBG", "15;0")
        ])
        .color,
        ColorMode::TrueColor
    );
    // Brand colors need a known canvas: an unreported background falls back
    // to the terminal's named palette unless the theme is explicit.
    assert_eq!(
        resolve(&[("COLORTERM", "truecolor")]).color,
        ColorMode::Ansi16
    );
    let dark: NextAppearanceSettings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
    assert_eq!(
        Appearance::resolve(&dark, false, env(&[("COLORTERM", "truecolor")])).color,
        ColorMode::TrueColor
    );
    assert_eq!(resolve(&[("TERM", "dumb")]).color, ColorMode::NoColor);
    assert_eq!(
        resolve(&[("TERM", "xterm-256color"), ("COLORFGBG", "0;15")]).color,
        ColorMode::Ansi256
    );
    assert_eq!(resolve(&[("TERM", "xterm")]).color, ColorMode::Ansi16);
    assert_eq!(resolve(&[("COLORFGBG", "0;15")]).scheme, Scheme::Light);
    assert_eq!(resolve(&[("COLORFGBG", "15;0")]).scheme, Scheme::Dark);
    assert_eq!(resolve(&[("LANG", "en_US.UTF-8")]).glyphs, Glyphs::Unicode);
    assert_eq!(resolve(&[("LANG", "C")]).glyphs, Glyphs::Ascii);
    // Ambiguous-width marks are two cells wide under CJK locales.
    assert_eq!(resolve(&[("LANG", "ja_JP.UTF-8")]).glyphs, Glyphs::Ascii);
    assert_eq!(resolve(&[("LC_ALL", "zh_CN.UTF-8")]).glyphs, Glyphs::Ascii);
    assert_eq!(resolve(&[]).motion, Motion::Full);
    assert_eq!(
        Appearance::resolve(&auto, true, env(&[])).motion,
        Motion::Reduced
    );

    let explicit: NextAppearanceSettings =
        serde_json::from_str(r#"{"colorMode":"16","glyphs":"unicode","theme":"light"}"#).unwrap();
    assert_eq!(explicit.color, ColorChoice::Ansi16);
    let resolved = Appearance::resolve(&explicit, false, env(&[("NO_COLOR", "1"), ("LANG", "C")]));
    assert_eq!(
        resolved.color,
        ColorMode::Ansi16,
        "explicit app setting beats NO_COLOR"
    );
    assert_eq!(resolved.glyphs, Glyphs::Unicode);
    assert_eq!(resolved.scheme, Scheme::Light);
}

#[test]
fn appearance_settings_live_inside_settings_without_breaking_or_dropping_anything() {
    let parsed: Settings = serde_json::from_str(
        r#"{"reduceMotion":true,"nextAppearance":{"density":"compact","laterKey":42,"theme":"plaid"}}"#,
    )
    .expect("settings parse");
    assert!(parsed.reduce_motion);
    assert_eq!(
        parsed.next_appearance.rejected_keys(),
        ["theme".to_string()]
    );
    let written: serde_json::Value = serde_json::to_value(&parsed).expect("serialize");
    assert_eq!(
        written["nextAppearance"],
        serde_json::json!({"density": "compact", "laterKey": 42, "theme": "plaid"})
    );

    let wrong_type: Settings = serde_json::from_str(r#"{"nextAppearance":"dark","showCwd":false}"#)
        .expect("settings parse");
    assert!(!wrong_type.show_cwd, "other settings still load");
    assert_eq!(
        serde_json::to_value(&wrong_type).expect("serialize")["nextAppearance"],
        serde_json::json!("dark"),
        "a value this version cannot read is written back unchanged"
    );

    let untouched: serde_json::Value =
        serde_json::to_value(Settings::default()).expect("serialize defaults");
    assert!(
        untouched.get("nextAppearance").is_none(),
        "Classic users never get the key"
    );
}

fn bindings(entries: &[(&str, Option<&str>, Option<&str>)]) -> UserKeybindings {
    UserKeybindings {
        schema_version: KEYBINDINGS_SCHEMA_VERSION,
        bindings: entries
            .iter()
            .map(|(chord, action, context)| UserBinding {
                chord: chord.to_string(),
                action: action.map(str::to_string),
                context: context.map(str::to_string),
            })
            .collect(),
    }
}

#[test]
fn key_hints_show_the_working_chord_and_report_only_real_changes() {
    let defaults = KeyHints::resolve(&UserKeybindings::default());
    assert!(defaults.unreachable.is_empty());
    let text = defaults.parts.join(" ");
    assert!(
        text.contains("Enter send")
            && text.contains("Ctrl+K commands")
            && text.contains("Alt+H help"),
        "{text}"
    );

    // A new chord moves the hint.
    let rebound = KeyHints::resolve(&bindings(&[("f9", Some("openHelp"), None)]));
    assert!(rebound.parts.join(" ").contains("F9 help"), "{rebound:?}");

    // Enter always submits in the composer, so rebinding it is not a change.
    let enter = bindings(&[("enter", Some("newline"), Some("Chat"))]);
    assert!(KeyHints::resolve(&enter)
        .parts
        .join(" ")
        .contains("Enter send"));
    assert!(key_conflict_notices(&enter).is_empty());

    // Losing the palette key keeps the other hints and adds the warning.
    let palette = bindings(&[("ctrl+k", Some("newline"), Some("Chat"))]);
    let hints = KeyHints::resolve(&palette);
    assert_eq!(hints.unreachable, vec!["openCommandPalette"]);
    assert!(hints.parts.join(" ").contains("Enter send"), "{hints:?}");
    assert_eq!(
        key_conflict_notices(&palette),
        vec!["Key ctrl+k now newline (was openCommandPalette)".to_string()]
    );
    assert!(key_conflict_notices(&UserKeybindings::default()).is_empty());
}

#[test]
fn presentation_settings_reach_the_rendered_frame_through_from_settings() {
    let settings: Settings = serde_json::from_str(
        r#"{"reduceMotion":true,"nextAppearance":{"theme":"light","colorMode":"truecolor","glyphs":"ascii","density":"compact","hints":true}}"#,
    )
    .expect("settings parse");
    let presentation = NextPresentation::from_settings(
        &settings,
        &bindings(&[("ctrl+k", Some("newline"), Some("Chat"))]),
        env(&[("LANG", "en_US.UTF-8")]),
    );
    assert_eq!(presentation.appearance.scheme, Scheme::Light);
    assert_eq!(presentation.appearance.color, ColorMode::TrueColor);
    assert_eq!(presentation.appearance.glyphs, Glyphs::Ascii);
    assert_eq!(presentation.appearance.motion, Motion::Reduced);

    let app = next_app(presentation, &["first", "second"]);
    let buffer = draw_next(&app, 80, 24);
    let text = text_of(&buffer);
    assert!(text.is_ascii(), "{text}");
    assert!(text.contains("no key reaches openCommandPalette"), "{text}");
    // Compact density: no blank row between entries.
    let rows: Vec<&str> = text.lines().map(str::trim_end).collect();
    let first = rows
        .iter()
        .position(|row| *row == "first")
        .expect("first entry");
    assert_eq!(rows[first + 1], "you", "{text}");
    // Light scheme paints Brand light text.
    assert!(buffer
        .content
        .iter()
        .any(|cell| cell.fg == Color::Rgb(0x1A, 0x13, 0x20)));

    let quiet: Settings = serde_json::from_str("{}").expect("settings parse");
    let presentation =
        NextPresentation::from_settings(&quiet, &UserKeybindings::default(), env(&[]));
    assert_eq!(presentation.hints, None, "hints are opt-in");
    assert_eq!(presentation.appearance.motion, Motion::Full);
}

fn next_app(presentation: NextPresentation, messages: &[&str]) -> App {
    let mut app = App::new(Config::default(), CostTracker::new());
    app.has_credentials = true;
    app.next_presentation = presentation;
    for text in messages {
        app.push_message(Message::user(text.to_string()));
    }
    app.turn_start = None;
    app
}

fn draw_next(app: &App, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| claurst_tui::next::render_next(frame, app))
        .expect("draw");
    terminal.backend().buffer().clone()
}

#[test]
fn next_renders_with_brand_roles_and_honors_presentation_settings() {
    let truecolor = NextPresentation {
        appearance: appearance(ColorMode::TrueColor, Glyphs::Unicode),
        ..NextPresentation::default()
    };
    let app = next_app(truecolor, &["hello"]);
    let buffer = draw_next(&app, 80, 24);
    // The identity mark uses the Brand anchor (Coven Lavender).
    assert!(
        buffer
            .content
            .iter()
            .any(|cell| cell.fg == Color::Rgb(0x93, 0x86, 0xD0)),
        "Brand identity accent missing"
    );
    assert!(text_of(&buffer).contains("Coven · preview"));

    let plain = NextPresentation {
        appearance: appearance(ColorMode::NoColor, Glyphs::Ascii),
        hints: Some(KeyHints::resolve(&UserKeybindings::default())),
        ..NextPresentation::default()
    };
    let app = next_app(plain, &["hello"]);
    let buffer = draw_next(&app, 80, 24);
    let text = text_of(&buffer);
    assert!(text.is_ascii(), "{text}");
    assert!(text.contains("send"), "hint row missing:\n{text}");
    assert!(buffer
        .content
        .iter()
        .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset));
}

#[test]
fn next_wraps_wide_and_combining_text_by_cell_width_without_loss() {
    let samples = [
        "漢字かな交じり文の折り返しを確認する長い行です漢字かな交じり文",
        "e\u{301}e\u{301}e\u{301} combining marks stay attached to their base",
        "emoji 🧪🧪🧪 occupy two cells each and must not overflow the pane",
        "/Users/someone/projects/a/very/long/path/that/does/not/contain/any/spaces/at/all.rs",
    ];
    let presentation = NextPresentation {
        appearance: appearance(ColorMode::NoColor, Glyphs::Unicode),
        ..NextPresentation::default()
    };
    for sample in samples {
        let app = next_app(presentation.clone(), &[sample]);
        for (width, height) in [(40u16, 24u16), (23, 30)] {
            let buffer = draw_next(&app, width, height);
            let rows: Vec<String> = text_of(&buffer).lines().map(str::to_string).collect();
            // Reassemble the wrapped transcript rows between the label and
            // the status row; nothing may be cut.
            let start = rows.iter().position(|row| row == "you").expect("label") + 1;
            let joined: String = rows[start..]
                .iter()
                .take_while(|row| !row.is_empty() && !row.starts_with("ready"))
                .map(String::as_str)
                .collect();
            let compact: String = sample.chars().filter(|c| *c != ' ').collect();
            let rendered: String = joined.chars().filter(|c| *c != ' ').collect();
            assert_eq!(rendered, compact, "{width}x{height}: {sample}");
        }
    }
}

#[test]
fn next_composer_grows_with_the_draft_and_styles_only_the_prompt_glyph() {
    let look = appearance(ColorMode::TrueColor, Glyphs::Unicode);
    let mut app = next_app(
        NextPresentation {
            appearance: look,
            ..NextPresentation::default()
        },
        &[],
    );
    app.prompt_input.text = format!("first line\n{}\nlast line", "x".repeat(70));
    let buffer = draw_next(&app, 30, 24);
    let text = text_of(&buffer);
    let rows: Vec<&str> = text.lines().collect();
    let composer_start = rows
        .iter()
        .position(|row| row.starts_with("› first line"))
        .unwrap_or_else(|| panic!("composer missing:\n{text}"));
    // 1 + ceil(72 / 30) + 1 rows of draft, all visible, ending with the last.
    assert!(
        rows[composer_start..]
            .iter()
            .any(|row| row.trim_end() == "  last line"),
        "{text}"
    );
    let xs: usize = rows[composer_start..]
        .iter()
        .map(|row| row.matches('x').count())
        .sum();
    assert_eq!(xs, 70, "the wrapped draft is drawn in full:\n{text}");

    // Only the prompt glyph carries the focus attributes.
    let width = usize::from(buffer.area.width);
    let prompt = &buffer.content[composer_start * width];
    let after = &buffer.content[composer_start * width + 1];
    assert!(prompt.modifier.contains(Modifier::UNDERLINED));
    assert!(!after.modifier.contains(Modifier::UNDERLINED));
}
