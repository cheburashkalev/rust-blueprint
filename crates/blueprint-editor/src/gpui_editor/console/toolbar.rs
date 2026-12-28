use super::*;
fn tool(
    id: &'static str,
    title: &'static str,
    icon: Icon,
    compact: bool,
    on: bool,
) -> gpui::Stateful<Div> {
    btn(id, if compact { "" } else { title }, Some(icon), on)
        .flex_shrink_0()
        .tooltip(move |_, cx| cx.new(|_| Hint(title.into())).into())
}
fn sep() -> Div {
    div().w(px(1.)).h(px(23.)).flex_shrink_0().bg(rgb(0x444852))
}
fn result_color(s: &str) -> u32 {
    if s.ends_with("exit code: 0")
        || s.ends_with("exit status: 0")
        || s == "Workspace check finished"
        || s.starts_with("Tests passed")
    {
        GREEN
    } else if s == "Stopped" {
        SUB
    } else {
        RED
    }
}
impl Editor {
    pub(super) fn console_toolbar(
        &mut self,
        compact: bool,
        active: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &mut self.console_panel;
        let width = state.size.get().0;
        let tiny = width < 1050.;
        let field = state.search.field(FIELD, cx);
        let stream = state.stream;
        let n = state.log.hits.len();
        let hit = if n == 0 { 0 } else { state.log.hit + 1 };
        let searching = !state.log.options.query.is_empty();
        let mut bar = row(if compact { 50. } else { 56. })
            .w_full()
            .px_3()
            .gap(px(if compact { 6. } else { 12. }))
            .whitespace_nowrap()
            .bg(rgb(0x25272c))
            .border_b_1()
            .border_color(rgb(EDGE))
            .child(glyph(Icon::Console, BLUE))
            .when(!tiny, |d| {
                d.child(
                    div()
                        .text_size(px(if compact { 16. } else { 18. }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Console"),
                )
                .child(sep())
            });
        if !tiny && let Some(target) = self.graphite_target(compact, true, cx) {
            bar = bar
                .child(glyph(Icon::Run, GREEN))
                .child(target.flex_shrink_0());
        }
        let state = &self.console_panel;
        let status = if active {
            Some(("Running", GREEN))
        } else {
            state.outcome.as_ref().map(|(_, s)| {
                let color = result_color(s);
                (
                    if color == GREEN {
                        "Finished"
                    } else if color == SUB {
                        "Stopped"
                    } else {
                        "Failed"
                    },
                    color,
                )
            })
        };
        if let Some((name, fg)) = status {
            bar = bar.child(
                row(30.)
                    .gap_1()
                    .text_color(rgb(fg))
                    .child(glyph(
                        if active {
                            Icon::Run
                        } else if fg == GREEN {
                            Icon::Check
                        } else {
                            Icon::Alert
                        },
                        fg,
                    ))
                    .when(width >= 740., |bar| bar.child(name)),
            );
            if !compact
                && let Some((_, s)) = &state.outcome
                && let Some((_, code)) = s.rsplit_once("exit code: ")
            {
                bar = bar.child(
                    div()
                        .text_color(rgb(SUB))
                        .child(format!("Exit code {code}")),
                );
            }
        }
        let modes = [
            Stream::All,
            Stream::Build,
            Stream::Program,
            Stream::Warnings,
            Stream::Errors,
            Stream::Raw,
        ];
        bar = bar.child(sep()).child(
            self.select_option(
                "console-filter",
                stream.title(),
                modes.into_iter().map(|m| (m.title().into(), m)).collect(),
                cx,
                |e, s, _, cx| {
                    let state = &mut e.console_panel;
                    state.stream = s;
                    state.selected = None;
                    state.reveal = true;
                    state.scroll = Default::default();
                    cx.notify();
                },
            )
            .w(px(if tiny { 104. } else { 133. }))
            .flex_shrink_0(),
        );
        if !compact {
            for (level, filter, fg) in [
                (Severity::Error, Stream::Errors, RED),
                (Severity::Warning, Stream::Warnings, AMBER),
            ] {
                let count = state
                    .reports
                    .values()
                    .filter(|r| r.problem.severity == level)
                    .count();
                if count == 0 {
                    continue;
                }
                let text = format!(
                    "{} {}{}",
                    count,
                    level.label().to_lowercase(),
                    if count > 1 { "s" } else { "" }
                );
                bar = bar.child(
                    btn(
                        if level == Severity::Error {
                            "console-errors"
                        } else {
                            "console-warnings"
                        },
                        &text,
                        Some(Icon::Alert),
                        stream == filter,
                    )
                    .text_color(rgb(fg))
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.console_panel.stream = if e.console_panel.stream == filter {
                            Stream::All
                        } else {
                            filter
                        };
                        e.console_panel.reveal = true;
                        cx.notify();
                    })),
                );
            }
        }
        bar = bar.child(
            div()
                .w(px(if tiny {
                    146.
                } else if compact {
                    if searching { 164. } else { 238. }
                } else {
                    (width * 0.17).clamp(220., 452.)
                }))
                .flex_shrink_0()
                .on_key_down(cx.listener(|e, ev: &gpui::KeyDownEvent, w, cx| {
                    match ev.keystroke.key.as_str() {
                        "enter" => e.console_panel.jump(ev.keystroke.modifiers.shift),
                        "escape" => {
                            e.console_tail(cx);
                            w.focus(&e.focus, cx);
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(field),
        );
        if searching {
            bar = bar.child(format!("{hit}/{n}"));
            for back in [true, false] {
                bar = bar.child(
                    tool(
                        if back { "console-prev" } else { "console-next" },
                        if back { "Previous match" } else { "Next match" },
                        if back { Icon::Up } else { Icon::Down },
                        true,
                        false,
                    )
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.console_panel.jump(back);
                        cx.notify();
                    })),
                );
            }
            bar = bar.child(
                tool("console-reset", "Clear search", Icon::Close, true, false)
                    .on_click(cx.listener(|e, _, _, cx| e.console_tail(cx))),
            );
        }
        let short = width < 1840.;
        let keep_console_focus = state.input_active;
        bar = bar
            .child(div().flex_1())
            .child(
                tool(
                    "console-follow",
                    "Auto-scroll",
                    Icon::FollowOutput,
                    short,
                    !state.paused && !searching,
                )
                .on_click(cx.listener(|e, _, _, cx| {
                    if e.console_panel.paused || !e.console_panel.log.options.query.is_empty() {
                        e.console_tail(cx);
                    } else {
                        e.console_panel.paused = true;
                        cx.notify();
                    }
                })),
            )
            .child(
                tool("console-wrap", "Wrap lines", Icon::Wrap, short, state.wrap).on_click(
                    cx.listener(|e, _, _, cx| {
                        e.console_panel.wrap ^= true;
                        e.console_panel.scroll = Default::default();
                        e.console_panel.reveal = true;
                        cx.notify();
                    }),
                ),
            )
            .child(
                tool("console-copy", "Copy", Icon::Copy, short, false).on_click(cx.listener(
                    |e, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            e.console[e.console_panel.start..].into(),
                        ));
                        e.set_status("Console output copied".into());
                        cx.notify();
                    },
                )),
            )
            .child(
                tool("console-clear", "Clear", Icon::ClearLog, short, false)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|e, _, w, _| {
                            if e.console_focus.is_focused(w) {
                                w.prevent_default();
                            }
                        }),
                    )
                    .on_click(cx.listener(move |e, _, w, cx| {
                        e.console_panel.clear(e.console.len());
                        if keep_console_focus
                            && e.session
                                .job
                                .as_ref()
                                .is_some_and(|job| job.accepts_input())
                        {
                            w.focus(&e.console_focus, cx);
                        }
                        cx.notify();
                    })),
            )
            .child(sep());
        if active {
            bar = bar.child(
                tool("console-stop", "Stop", Icon::Stop, tiny, false)
                    .bg(rgb(0x4d3037))
                    .text_color(rgb(RED))
                    .on_click(cx.listener(|e, _, _, cx| {
                        let result = e.session.stop_execution();
                        e.report(result);
                        cx.notify();
                    })),
            );
        } else {
            let cmd = match state.mode {
                Mode::Check => Command::Run(true),
                Mode::Run => Command::Run(false),
                Mode::Debug => Command::Debug,
                Mode::Trace => Command::Trace,
            };
            bar = bar.child(
                command(
                    cx,
                    "console-run",
                    if tiny { "" } else { "Rerun" },
                    Some(Icon::Refresh),
                    false,
                    cmd,
                )
                .bg(rgb(0x233f34))
                .text_color(rgb(GREEN)),
            );
        }
        if !self.floating.contains_key(&Pane::Console) {
            let zone = self.settings.dock.zone(Pane::Console);
            if zone == Zone::Bottom {
                bar = bar.child(
                    tool(
                        "console-fit",
                        "Expand or restore panel",
                        Icon::Fit,
                        true,
                        false,
                    )
                    .on_click(cx.listener(|e, _, w, cx| {
                        e.settings.bottom_height =
                            e.console_panel.previous_height.take().unwrap_or_else(|| {
                                e.console_panel.previous_height = Some(e.settings.bottom_height);
                                theme::drawer_height(
                                    w.viewport_size().height.into(),
                                    true,
                                    f32::MAX,
                                )
                            });
                        cx.notify();
                    })),
                );
            }
            bar = bar.child(command(
                cx,
                "console-close",
                "",
                Some(Icon::Close),
                false,
                Command::Show(zone),
            ));
        }
        bar
    }

    pub(super) fn console_status(
        &self,
        interactive: bool,
        searching: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = &self.console_panel;
        let mut bar = row(40.)
            .px_3()
            .gap_2()
            .border_t_1()
            .border_color(rgb(EDGE))
            .bg(rgb(0x222429));
        let can_collapse = state.expanded && !searching && state.stream == Stream::All;
        let collapse = |cx: &mut Context<Self>| {
            btn(
                "console-collapse-output",
                "Collapse output",
                Some(Icon::Up),
                false,
            )
            .on_click(cx.listener(|e, _, _, cx| {
                e.console_panel.expanded = false;
                cx.notify();
            }))
        };
        if (searching || state.paused) && !(interactive && state.input_active) {
            if searching {
                bar = bar
                    .child(glyph(Icon::Search, BLUE))
                    .child(format!("{} matches", state.log.hits.len()))
                    .when(width > 600., |d| {
                        d.child(sep())
                            .child("Enter   Next      Shift+Enter   Previous")
                    });
            } else {
                bar = bar.child("Auto-scroll off");
            }
            return Some(
                bar.child(div().flex_1())
                    .when(can_collapse, |bar| bar.child(collapse(cx)))
                    .child(
                        btn(
                            "console-tail",
                            "Jump to end",
                            Some(Icon::FollowOutput),
                            true,
                        )
                        .on_click(cx.listener(|e, _, _, cx| e.console_tail(cx))),
                    ),
            );
        }
        if interactive {
            let capture = state.input_active;
            return Some(
                bar.bg(rgb(0x233447))
                    .child(glyph(Icon::Keyboard, BLUE))
                    .child(if capture {
                        "Keyboard input active"
                    } else {
                        "Click to send keys to the running program"
                    })
                    .when(capture && width > 760., |d| {
                        d.child(sep())
                            .child(glyph(Icon::Console, BLUE))
                            .child("Keystrokes go directly to the running program")
                    })
                    .child(div().flex_1())
                    .when(capture && width > 520., |d| {
                        d.child("Esc   Release keyboard")
                    }),
            );
        }
        let (_, text) = state.outcome.as_ref()?;
        let color = result_color(text);
        Some(
            bar.text_color(rgb(color))
                .child(glyph(
                    if color == GREEN {
                        Icon::Check
                    } else if color == RED {
                        Icon::Alert
                    } else {
                        Icon::Stop
                    },
                    color,
                ))
                .child(div().flex_1().truncate().child(text.clone()))
                .when(can_collapse, |bar| bar.child(collapse(cx)))
                .when(width > 600., |d| {
                    d.child(div().text_color(rgb(SUB)).child("End of output"))
                }),
        )
    }
}
