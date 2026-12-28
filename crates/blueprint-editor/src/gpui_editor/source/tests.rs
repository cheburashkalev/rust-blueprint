use super::*;
use crate::gpui_editor::{
    App, Bounds, WindowBounds, WindowOptions, input, picker, run_window_test, shortcuts, size,
};
use anyhow::{Context as _, Result, ensure};
use std::{fs, path::PathBuf};

#[cfg(windows)]
#[test]
#[ignore = "Windows GPUI, rust-analyzer and a copy of the saved RustSnake project"]
fn source_saved_graph_navigation() -> Result<()> {
    use crate::gpui_editor::graphite_tests::{TestSettings, click_after_draw, key};
    use gpui::{AnyWindowHandle, point};
    let original = PathBuf::from(std::env::var("RB_TEST_SNAKE")?);
    let dir = tempfile::tempdir()?;
    let manifest = dir.path().join("Cargo.toml");
    fs::create_dir_all(dir.path().join("src/.rust-blueprint"))?;
    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "src/main.rs",
        "src/.rust-blueprint/main.rs.json",
    ] {
        if original.join(file).exists() {
            fs::copy(original.join(file), dir.path().join(file))?;
        }
    }
    let width = std::env::var("RB_SOURCE_WIDTH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2560.);
    run_window_test(
        move |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            picker::init(cx);
            let open = cx.open_window(
                WindowOptions {
                    show: true,
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(width), px(946.)),
                    ))),
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut services = blueprint_infrastructure::services();
                        services.settings = Box::leak(Box::<TestSettings>::default());
                        services.load_plugins = Default::default;
                        Editor::with_services(w, cx, services)
                    })
                },
            );
            cx.spawn(async move |cx| {
                let h = open.await?;
                cx.update(|cx| h.update(cx, |e, _, cx| -> Result<()> {
                let workspace = e.session.open_workspace(e.services, &manifest)?;
                e.show_workspace_without_auto_index(workspace, cx)?;
                e.reveal_pane(Pane::Source);
                e.selected = Some(NodeId(76));
                Ok(())
                }))??;
                let win = AnyWindowHandle::from(h);
                cx.update(|cx| win.update(cx, |_, w, cx| w.draw(cx).clear(cx)))?;
                for _ in 0..400 {
                    cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
                    if cx.update(|cx| h.update(cx, |e, _, _| {
                        e.displayed_source().is_some_and(|v| {
                            v.syntax.layers(0, v.text.len())[0].iter().any(|s|
                                &v.text[s.bytes.clone()] == "next_coordinate"
                                    && s.role == blueprint_application::analysis::highlighting::Role::Function)
                        })
                    }))? {return Ok(h);}
                }
                anyhow::bail!("Source never received semantic colors for next_coordinate")
            })
        },
        move |cx, h| {
            let win = AnyWindowHandle::from(h);
            let draw = |cx: &mut App| win.update(cx, |_, w, cx| w.draw(cx).clear(cx));
            for _ in 0..4 {
                draw(cx)?;
            }
            let ed = h.read(cx)?;
            let view = ed.displayed_source().unwrap();
            let m = view
                .mapping(ed.session.graph(), NodeId(76))
                .context("missing call")?;
            let span = m.span.as_ref().context("missing span")?;
            ensure!(
                view.lines_label(span) == "82–84",
                "wrong range {} {:?}",
                view.lines_label(span),
                &view.text[span.clone()]
            );
            ensure!(
                ed.source_badge()
                    .is_some_and(|(_, s, _)| s.contains("82–84"))
            );
            let rows = m.sorted(PinSort::Line, false);
            ensure!(rows.len() == 3);
            ensure!(
                rows.iter().map(|r| r.line).collect::<Vec<_>>() == [Some(81), Some(82), Some(83)],
                "pin mapping {:?}",
                rows.iter()
                    .map(|r| (&r.name, &r.value, &r.connection, r.line))
                    .collect::<Vec<_>>()
            );
            ensure!(
                rows[0].peer == Some(NodeId(129))
                    && rows[1].value == "173"
                    && rows[2].peer == Some(NodeId(77))
            );
            let (width, height) = ed.source_panel_state.size.get();
            let bounds = view.scroll.0.borrow().base_handle.bounds();
            let y = f32::from(bounds.origin.y);
            ensure!(height > 280. && y > 0.);
            if width >= 1100. {
                let compact = (width * 0.36).clamp(462., 920.) < 730.;
                let sort_y = y + if compact { 206. } else { 231. };
                click_after_draw(cx, win, width - 48., sort_y)?;
                draw(cx)?;
                ensure!(
                    h.read(cx)?.source_panel_state.descending,
                    "Pin sorting {width} {y} {sort_y}"
                );
                click_after_draw(
                    cx,
                    win,
                    width - 110.,
                    sort_y + if compact { 62. } else { 71. },
                )?;
                draw(cx)?;
                ensure!(h.read(cx)?.source_cursor_line == Some(82), "Pin navigation");
            }
            key(cx, win, "ctrl-f")?;
            draw(cx)?;
            h.update(cx, |e, _, cx| {
                e.source_panel_state
                    .filter
                    .field("Find in source…", cx)
                    .update(cx, |f, cx| f.set_value("next_coordinate", cx));
            })?;
            draw(cx)?;
            let before = h.read(cx)?.displayed_source().unwrap().display.hits.len();
            ensure!(before >= 4, "Search {before}");
            key(cx, win, "enter")?;
            draw(cx)?;
            ensure!(
                h.read(cx)?.displayed_source().unwrap().display.hit == 1,
                "Next search result"
            );
            h.update(cx, |e, w, cx| {
                e.focus_source_search(true, w, cx);
                e.source_panel_state
                    .line_input
                    .field("Line number", cx)
                    .update(cx, |f, cx| f.set_value("83", cx));
            })?;
            draw(cx)?;
            key(cx, win, "enter")?;
            draw(cx)?;
            ensure!(h.read(cx)?.source_cursor_line == Some(82), "Go to line");
            h.update(cx, |e, _, _| {
                e.source_panel_state.wrap = true;
                e.selected = Some(NodeId(74));
            })?;
            draw(cx)?;
            let e = h.read(cx)?;
            let v = e.displayed_source().unwrap();
            ensure!(v.display.rows.len() > v.lines.len());
            ensure!(v.line_of(v.display.cursor.unwrap()) == 78, "Follow graph");
            let at = v.text.find("next_coordinate(food_cell").unwrap();
            let row = v
                .display
                .rows
                .iter()
                .position(|r| r.bytes.contains(&at))
                .unwrap();
            let (origin, offset, list_width) = {
                let scroll = v.scroll.0.borrow();
                let bounds = scroll.base_handle.bounds();
                (
                    bounds.origin,
                    scroll.base_handle.offset(),
                    f32::from(bounds.size.width),
                )
            };
            let (line_height, font) = if width < 1640. {
                (24., 15.)
            } else {
                (26., 17.)
            };
            let gutter = if list_width > 900. { 82. } else { 60. };
            let col = v.text[v.display.rows[row].bytes.start..at].chars().count();
            let x = f32::from(origin.x) + gutter + 8. + (col as f32 + 4.) * font * 0.55;
            let y = f32::from(origin.y + offset.y) + (row as f32 + 0.5) * line_height;
            click_after_draw(cx, win, x, y)?;
            draw(cx)?;
            ensure!(
                h.read(cx)?.selected == Some(NodeId(76)),
                "Code click at {x} {y} selected {:?}",
                h.read(cx)?.selected
            );
            let gutter_x = f32::from(origin.x) + 11.;
            click_after_draw(cx, win, gutter_x, y)?;
            draw(cx)?;
            let ed = h.read(cx)?;
            ensure!(ed.selected == Some(NodeId(76)), "Gutter changed selection");
            ensure!(
                ed.session
                    .execution_preferences
                    .breakpoints
                    .at(&ed.source_identity(), 81)
                    .is_some(),
                "Gutter breakpoint"
            );
            key(cx, win, "f9")?;
            draw(cx)?;
            let ed = h.read(cx)?;
            ensure!(
                ed.session
                    .execution_preferences
                    .breakpoints
                    .at(&ed.source_identity(), 81)
                    .is_none(),
                "F9 breakpoint"
            );
            drop(dir);
            Ok(())
        },
    )
}

#[test]
fn wrapped_source_preserves_unicode_and_offsets() {
    let text = "fn main() {\r\n    let тест = \"🚀\";\r\n    let a = тест;\r\n}\r\n";
    let mut v = SourceView::new(text.into(), Default::default());
    v.update_display(6, "тест", None, true, false);
    assert_eq!(v.display.hits.len(), 2);
    for (i, line) in text.lines().enumerate() {
        let assembled = v
            .display
            .rows
            .iter()
            .filter(|r| r.line == i)
            .map(|r| &text[r.bytes.clone()])
            .collect::<String>();
        assert_eq!(assembled, line);
    }
    v.update_display(0, "", None, true, false);
    assert_eq!(v.lines.len(), v.display.rows.len());
    assert!(v.display.hits.is_empty());
}

#[test]
fn source_rust_analyzer_resolves_shadowed_bindings() -> Result<()> {
    use blueprint_application::analysis::{
        Analyzer,
        highlighting::{Role, symbols},
    };
    let source = "const SIZE: u32 = 1;\nstruct State { count: u32 }\nfn bump(input: u32) {\n    let mut total = input;\n    total += SIZE;\n    let total = State { count: total };\n    println!(\"🦀 {}\", total.count);\n}\nfn main() { bump(0); }\n";
    let dir = tempfile::tempdir()?;
    crate::project::write_project(source, dir.path(), &Default::default())?;
    let path = dir.path().join("src/main.rs").canonicalize()?;
    let mut analyzer = Analyzer::new(
        blueprint_infrastructure::analyzer::connect,
        &blueprint_infrastructure::storage::Disk,
        blueprint_infrastructure::analyzer::std_source_path,
    );
    let snapshot = analyzer.snapshot(&path, source, 1)?;
    let tokens = symbols(&snapshot)?;
    let at = |s: &str| {
        tokens
            .iter()
            .find(|token| token.bytes.start == source.find(s).unwrap())
            .map(|t| (t.role, t.mutable))
    };
    ensure!(
        at("input;") == Some((Role::Parameter, false)),
        "tokens {tokens:?}"
    );
    ensure!(
        at("total +=") == Some((Role::Local, true)),
        "mutable {tokens:?}"
    );
    ensure!(
        at("total.count") == Some((Role::Local, false)),
        "shadowed {tokens:?}"
    );
    ensure!(
        at("SIZE;") == Some((Role::Constant, false)),
        "constant {tokens:?}"
    );
    ensure!(
        at("count);") == Some((Role::Field, false)),
        "field {tokens:?}"
    );
    Ok(())
}

#[test]
fn lexical_colors_and_pairs_ignore_literals_and_comments() {
    use blueprint_application::analysis::highlighting::Role;
    let text = "fn test() { /* ) */ let mut x = vec![r\"[\", \"}\"]; x.push(\"(\"); }";
    let syntax = syntax::Syntax::new(text);
    let lex = syntax.layers(0, text.len())[1];
    let token = |word: &str| lex.iter().find(|s| &text[s.bytes.clone()] == word).unwrap();
    assert_eq!(token("test").role, Role::Function);
    assert_eq!(token("vec").role, Role::Macro);
    assert_eq!(token("push").role, Role::Function);
    assert!(token("x").mutable);
    let open = text.find('{').unwrap();
    let close = text.len() - 1;
    assert_eq!(syntax.pair(Some(open)), Some((open, close)));
    assert_eq!(syntax.pair(Some(text.len())), Some((close, open)));
    assert_eq!(syntax.pair(text.find(") */")), None);
    assert_eq!(syntax.pair(text.find('}')), None);
    assert_eq!(
        syntax.pair(text.find('[')),
        Some((text.find('[').unwrap(), text.find(']').unwrap()))
    );
    assert_eq!(syntax::indent_starts("    \t    x"), [0, 4, 5]);
    assert_eq!(syntax::indent_starts("   x"), Vec::<usize>::new());
}

#[test]
fn syntax_contrast_survives_graph_search_and_pin_selection() {
    use blueprint_application::analysis::highlighting::Role::*;
    fn luminance(color: u32) -> f64 {
        let linear = |shift: u32| {
            let v = f64::from((color >> shift) & 255) / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    }
    for role in [
        Keyword, Primitive, Type, Trait, Variant, Generic, Module, Field, Function, Macro, Local,
        Parameter, Constant, Attribute, Lifetime, Escape, Number, String, Comment, Operator,
    ] {
        for (active, backgrounds) in [
            (false, &[0x1b1d22, 0x213147, 0x252b35][..]),
            (
                true,
                &[
                    syntax::NODE,
                    syntax::MARK,
                    syntax::CURRENT_HIT,
                    syntax::HIT,
                    syntax::ERROR,
                    syntax::PAIR,
                ][..],
            ),
        ] {
            for bg in backgrounds {
                let ratio = (luminance(syntax::ink(role, active)) + 0.05) / (luminance(*bg) + 0.05);
                assert!(ratio >= 4.5, "{role:?} on {bg:x} has contrast {ratio}");
            }
        }
    }
}
