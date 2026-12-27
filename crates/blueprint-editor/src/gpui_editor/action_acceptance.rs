use super::*;
use crate::gpui_editor::{Document, Settings, input, run_window_test};
use crate::graph::NodeId;
use anyhow::{Context as _, Result};
use gpui::{WindowOptions, point};
use std::time::{Duration, Instant};

const QUERIES: [(&str, &str); 30] = [
    ("integer", "Integer"),
    ("строка", "Text"),
    ("флаг", "Boolean"),
    ("условие", "Branch"),
    ("print", "Print"),
    ("форматирование", "println!"),
    ("сумма", "+ Add"),
    ("вычесть", "- Subtract"),
    ("произведение", "* Multiply"),
    ("деление", "/ Divide"),
    ("остаток", "% Remainder"),
    ("==", "== Equal"),
    ("меньше", "< Less than"),
    ("logical or", "|| Logical OR"),
    ("перебор", "For"),
    ("цикл пока", "While"),
    ("вернуть", "Return"),
    ("result ошибка", "Err"),
    ("option значение", "Some"),
    ("массив", "Array"),
    ("кортеж", "Tuple"),
    ("range", "Range"),
    ("parse json", "Decode JSON"),
    ("serialize json", "Encode JSON"),
    ("имена полей", "Get Field Names"),
    ("индекс", "Index"),
    ("compute_total", "compute_total"),
    ("billing total", "compute_total"),
    ("order_count", "order_count"),
    ("lookup_order", "lookup_order"),
];

fn rank(choices: &[Choice]) {
    let mut success = 0;
    for (query, expected) in QUERIES {
        let result = matching_rows(choices, &BTreeSet::new(), query, true, false, false);
        let top = result
            .iter()
            .filter_map(|row| match row {
                Row::Action(i, _) => Some(choices[*i].title.as_str()),
                _ => None,
            })
            .take(5)
            .collect::<Vec<_>>();
        eprintln!("BP06 | {query} | {expected} | {}", top.join(", "));
        success += usize::from(top.contains(&expected));
    }
    eprintln!("BP06 top five: {success}/30");
    assert!(success >= 27);
}

fn validate_choices(editor: &Editor, from: Option<Pin>, to: Option<Pin>) -> Result<Vec<Choice>> {
    let choices = editor.action_choices(from, to)?;
    let mut checked = 0;
    for item in choices.iter().filter(|item| item.available) {
        let mut graph = editor.session.graph().clone();
        let id = graph.place(item.node.clone(), [0., 0.])?;
        let link = if let Some(from) = from {
            Link {
                from,
                to: Pin {
                    node: id,
                    slot: item.slot.context("missing input")?,
                },
            }
        } else {
            Link {
                from: Pin {
                    node: id,
                    slot: item.output_slot.context("missing output")?,
                },
                to: to.context("missing target")?,
            }
        };
        graph
            .connect(link)
            .with_context(|| format!("Menu offered an invalid connection: {}", item.title))?;
        checked += 1;
    }
    assert!(checked > 0);
    eprintln!("BP06 validated {checked} connections from {from:?} to {to:?}");
    Ok(choices)
}

#[test]
#[ignore = "uses the native Windows GPUI renderer"]
fn bp06_palette_acceptance() -> Result<()> {
    run_window_test(
        |cx| {
            input::init(cx);
            cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                |w, cx| {
                    cx.new(|cx| {
                        let mut editor = Editor::new(w, cx);
                        editor.settings = Settings::default();
                        editor.welcome = false;
                        editor
                    })
                },
            )
        },
        |cx, handle| {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("lib.rs");
            std::fs::write(
                &path,
                r#"
            fn demo(shared: &Order, editing: &mut Order, list: &Bag<i64>, n: i64) {}
            struct Order { count:i64 }
            impl Order {
                fn order_count(&self) -> i64 { self.count }
                fn reset(&mut self) {self.count=0;}
                fn reset_later<'a>(&'a mut self){self.reset();}
            }
            struct Bag<T>(T);
            impl Bag<i64> {fn first_number(&self)->i64 { self.0 }}
            impl Bag<String> {fn first_string(&self)->&str { &self.0 }}
            mod billing {
                pub fn compute_total(number:i64)->i64 { number*2 }
                fn private_fee()->i64 { 1 }
            }
            fn lookup_order() -> Option<i64> { None }
            fn string_result() -> Option<String> { None }
            fn consume(value:Option<i64>) {}
        "#,
            )?;
            handle.update(cx, |e, w, cx| exercise(e, w, cx, &path))??;
            Ok(())
        },
    )
}

fn exercise(
    e: &mut Editor,
    w: &mut Window,
    cx: &mut Context<Editor>,
    path: &std::path::Path,
) -> Result<()> {
    let prefs_file = path.with_file_name("gpui.json");
    e.settings.action_test_path = Some(prefs_file.clone());
    let document = Document::open_with(&blueprint_infrastructure::storage::Disk, path)?;
    e.set_graph(document.select_graph(0)?);
    e.session.function = 0;
    e.session.document = Some(document);
    e.refresh_calls();
    let plain = e.action_choices(None, None)?;
    rank(&plain);
    let has = |items: &[Choice], name: &str| items.iter().any(|c| c.title == name && c.available);
    assert!(!has(&plain, "private_fee"));
    assert!(
        plain
            .iter()
            .any(|c| c.title == "private_fee" && c.info.blocked.is_some())
    );
    let entry = |slot| {
        Some(Pin {
            node: NodeId(0),
            slot,
        })
    };
    let shared = validate_choices(e, entry(1), None)?;
    assert!(has(&shared, "order_count"));
    assert!(!has(&shared, "reset"));
    assert!(!has(&shared, "reset_later"));
    assert!(!has(&shared, "first_number"));
    let mutable = validate_choices(e, entry(2), None)?;
    assert!(has(&mutable, "reset"));
    assert!(has(&mutable, "reset_later"));
    let generic = validate_choices(e, entry(3), None)?;
    assert!(has(&generic, "first_number"));
    assert!(!has(&generic, "first_string"));
    validate_choices(e, entry(4), None)?;
    validate_choices(e, entry(0), None)?;
    let target = plain
        .iter()
        .find(|c| c.title == "consume")
        .context("missing consume")?;
    let id = e.session.fixture_graph_mut().place(target.node.clone(), [400., 200.])?;
    let to = Some(Pin { node: id, slot: 1 });
    let values = validate_choices(e, None, to)?;
    assert!(has(&values, "lookup_order"));
    assert!(!has(&values, "string_result"));
    validate_choices(e, None, Some(Pin { node: id, slot: 0 }))?;
    let pos = point(px(240.), px(180.));
    e.open_palette(pos, entry(1), w, cx);
    let m = e.panel.menu.as_mut().context("missing menu")?;
    m.filter = "reset".into();
    m.sensitive = false;
    m.refresh();
    let blocked = m
        .rows
        .iter()
        .position(|r| matches!(r,Row::Action(i,_) if m.choices[*i].title=="reset"))
        .context("missing blocked action")?;
    let baseline = e.session.graph().clone();
    e.choose_action(blocked, w, cx);
    assert_eq!(e.session.graph(), &baseline);
    assert!(e.panel.menu.is_some());
    e.open_palette(pos, None, w, cx);
    let m = e.panel.menu.as_mut().context("missing menu")?;
    m.filter = "compute_total".into();
    m.refresh();
    e.toggle_action_star(0, w, cx);
    assert_eq!(e.settings.favorite_actions.len(), 1);
    e.choose_action(0, w, cx);
    assert_eq!(e.settings.recent_actions.len(), 1);
    let prefs: Settings = serde_json::from_slice(&std::fs::read(&prefs_file)?)?;
    assert!(prefs.favorite_actions.contains(&prefs.recent_actions[0]));
    for i in 0..600 {
        let mut f = target.node.function.clone().context("function expected")?;
        f.path = format!("example::worker_{i}");
        e.session.calls.push(f);
    }
    e.open_palette(pos, None, w, cx);
    let m = e.panel.menu.as_mut().context("missing async menu")?;
    for query in ["worker_3", "worker_59", "worker_578"] {
        m.filter = query.into();
        m.search();
    }
    assert!(m.jobs.pending());
    let stop = Instant::now() + Duration::from_secs(5);
    while e.searching_actions() && Instant::now() < stop {
        e.poll_actions();
        std::thread::yield_now();
    }
    let m = e.panel.menu.as_mut().context("closed menu")?;
    assert!(matches!(m.rows.first(),Some(Row::Action(i,_)) if m.choices[*i].title=="worker_578"));
    m.active = 0;
    m.keep_keyboard_choice();
    m.filter = "worker".into();
    m.search();
    let stop = Instant::now() + Duration::from_secs(5);
    while e.searching_actions() && Instant::now() < stop {
        e.poll_actions();
        std::thread::yield_now();
    }
    let m = e.panel.menu.as_mut().context("no results")?;
    let Some(Row::Action(i, _)) = m.rows.get(m.active) else {
        anyhow::bail!("lost selection")
    };
    assert_eq!(m.choices[*i].title, "worker_578");
    assert!(m.active > 0);
    m.filter = "worker_20".into();
    m.search();
    let doc = e.session.document.as_mut().context("missing document")?;
    doc.set_source(&format!("{}\n", doc.source))?;
    assert!(e.poll_actions());
    assert!(e.panel.menu.is_none());
    e.open_palette(pos, None, w, cx);
    let m = e
        .panel
        .menu
        .as_mut()
        .context("missing palette after edit")?;
    m.filter = "worker".into();
    m.search();
    e.session.function = 1;
    assert!(e.poll_actions());
    assert!(e.panel.menu.is_none());
    Ok(())
}
