use super::*;
use crate::graph::Adapter;
use anyhow::{Context as _, Result, ensure};

struct Offer {
    link: Link,
    moving: Option<Link>,
    adapter: Adapter,
    occupied: Option<Link>,
}

pub(super) struct WireMenu {
    offer: Option<Offer>,
    pub(super) preview: Option<super::promote::Preview>,
    pin: Pin,
    output: bool,
    at: [f32; 2],
}

impl Editor {
    pub(in crate::gpui_editor) fn clear_wire(&mut self) {
        self.canvas_state.connecting = None;
        self.canvas_state.connecting_input = None;
        self.canvas_state.moving_wire = None;
        self.canvas_state.wire_menu = None;
    }

    fn wires_at(&self, pin: Pin, output: bool) -> Vec<Link> {
        self.graph
            .links
            .iter()
            .copied()
            .filter(|link| {
                if output {
                    link.from == pin
                } else {
                    link.to == pin
                }
            })
            .collect()
    }

    pub(super) fn disconnect_wire(&mut self, link: Link) {
        self.clear_wire();
        self.graph.links.retain(|old| *old != link);
        self.record_change("Disconnect wire", Vec::new());
    }

    fn move_endpoint(&mut self, link: Link, output: bool) {
        self.clear_wire();
        self.canvas_state.moving_wire = Some(link);
        if output {
            self.canvas_state.connecting_input = Some(link.to);
        } else {
            self.canvas_state.connecting = Some(link.from);
        }
    }

    pub(super) fn open_pin_menu(&mut self, pin: Pin, output: bool, position: Point<Pixels>) {
        self.clear_wire();
        self.canvas_state.error = None;
        let local = position - self.canvas_state.origin.get();
        self.canvas_state.wire_menu = Some(WireMenu {
            offer: None,
            preview: None,
            pin,
            output,
            at: [f32::from(local.x), f32::from(local.y)],
        });
    }

    pub(super) fn start_wire(
        &mut self,
        pin: Pin,
        output: bool,
        alt: bool,
        control: bool,
        position: Point<Pixels>,
    ) {
        self.clear_wire();
        self.canvas_state.context = None;
        self.canvas_state.insertion = None;
        self.canvas_state.error = None;
        self.canvas_state.pointer = position;
        if alt || control {
            let wires = self.wires_at(pin, output);
            match wires.as_slice() {
                [] if alt => return,
                [] => {}
                [link] if alt => return self.disconnect_wire(*link),
                [link] => {
                    self.move_endpoint(*link, output);
                    return;
                }
                _ => {
                    self.open_pin_menu(pin, output, position);
                    return;
                }
            }
        }
        if output {
            self.canvas_state.connecting = Some(pin);
        } else {
            self.canvas_state.connecting_input = Some(pin);
        }
    }

    fn proposed_link(&self, pin: Pin, output: bool) -> Result<Link> {
        let link = match (
            output,
            self.canvas_state.connecting,
            self.canvas_state.connecting_input,
        ) {
            (true, _, Some(to)) => Link { from: pin, to },
            (false, Some(from), _) => Link { from, to: pin },
            _ => anyhow::bail!("Connect an output to an input"),
        };
        Ok(link)
    }

    fn proposed_wire(&self, pin: Pin, output: bool) -> Result<crate::graph::ConnectionPlan> {
        let link = self.proposed_link(pin, output)?;
        let moving = self.canvas_state.moving_wire;
        let plan = self.graph.plan_wire(link, None, moving)?;
        // A proposed connection can change Rust's expected type. Use a
        // snapshot hint to confirm, never to reject an otherwise legal rewire.
        Ok(self.semantic_wire_hint(link.from)
            .and_then(|ty| self.graph.plan_wire(link, Some(ty), moving).ok())
            .unwrap_or(plan))
    }

    pub(super) fn complete_wire(&mut self, pin: Pin, output: bool) {
        let plan = self.proposed_wire(pin, output);
        let original = self.canvas_state.moving_wire;
        if plan.is_err()
            && let Ok(link) = self.proposed_link(pin, output)
            && let Some(adapter) = self.graph.adapter_for(link, original)
        {
            let at = self.canvas_state.pointer;
            self.open_pin_menu(pin, output, at);
            self.offer_adapter(link, original, adapter);
            return;
        }
        let moving = original.is_some();
        self.clear_wire();
        match plan {
            Ok(plan) if plan.links != self.graph.links => {
                let links = plan.links;
                if let (Some(old), Some(&new)) = (original, links.last())
                    && let Some(route) = self.graph.routes.iter_mut().find(|r| r.link == old)
                {
                    route.link = new;
                }
                self.graph.links = links;
                self.record_change(
                    if moving { "Move wire" } else { "Connect pins" },
                    Vec::new(),
                );
            }
            Ok(_) => {}
            Err(error) => self.canvas_state.error = Some(error.to_string()),
        }
    }

    pub(super) fn wire_preview(&self, pin: Pin, output: bool) -> Result<&'static str> {
        let plan = match self.proposed_wire(pin, output) {
            Err(_)
                if self
                    .graph
                    .adapter_for(
                        self.proposed_link(pin, output)?,
                        self.canvas_state.moving_wire,
                    )
                    .is_some() =>
            {
                return Ok("Choose explicit conversion…");
            }
            result => result?,
        };
        ensure!(plan.links != self.graph.links, "Already connected");
        Ok(if plan.replaces && plan.unknown {
            "Replace existing connection · type unresolved"
        } else if plan.unknown {
            "Connect · type unresolved"
        } else if plan.replaces {
            "Replace existing connection"
        } else if self.canvas_state.moving_wire.is_some() {
            "Move wire"
        } else {
            "Connect"
        })
    }

    fn field_edit(&self, pin: Pin, output: bool) -> Option<crate::project::projections::PinEdit> {
        let doc = self.document.as_ref()?;
        let caller = doc.functions.items.get(self.function)?;
        crate::project::projections::edit(
            &self.graph,
            pin,
            output,
            self.current_owner_definition(),
            &doc.functions,
            caller.module_path(),
        )
    }

    pub(super) fn wire_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(menu) = &self.canvas_state.wire_menu else {
            return div();
        };
        if let Some(offer) = &menu.offer {
            return self.adapter_menu(offer, menu.at, cx);
        }
        if let Some(preview) = &menu.preview {
            return self.promotion_menu(preview, menu.at, cx);
        }
        let pin = menu.pin;
        let promote = self
            .graph
            .nodes
            .get(&pin.node)
            .and_then(|node| node.pin(pin.slot, menu.output))
            .is_some_and(|(_, s)| s != Signal::Flow);
        let links = self.wires_at(menu.pin, menu.output);
        let adapters = links
            .iter()
            .map(|link| self.graph.adapter_for(*link, None))
            .collect::<Vec<_>>();
        let aggregate = self.field_edit(pin, menu.output).map(|edit| match edit {
            crate::project::projections::PinEdit::Split(_) => "Split Struct Pin",
            crate::project::projections::PinEdit::Recombine(_) => "Recombine Struct Pin",
        });
        let output = menu.output;
        let watch = promote
            && self.document.is_some()
            && self.job.as_ref().is_none_or(|job| job.is_debug_session());
        let watch_label = if self.graph_watch_for_pin(pin, output).is_some() {
            "Remove Pin Watch"
        } else {
            "Watch Pin"
        };
        let extra = (adapters.iter().flatten().count()
            + usize::from(aggregate.is_some())
            + usize::from(watch)) as f32
            * 32.;
        let width = self.bounds[0].clamp(1., 380.);
        let height = (links.len() as f32 * 32. + extra + if promote { 80. } else { 40. })
            .min(self.bounds[1]);
        let mut list = div()
            .flex()
            .flex_col()
            .p_1()
            .bg(rgb(0x262c34))
            .when_some(aggregate, |d, title| {
                d.child(
                    div()
                        .id("split-fields")
                        .cursor_pointer()
                        .p_1()
                        .hover(|d| d.bg(rgb(style::HIGHLIGHT)))
                        .child(title)
                        .on_click(cx.listener(move |e, _, _, cx| {
                            e.clear_wire();
                            if let Some(edit) = e.field_edit(pin, output) {
                                match edit.apply(&mut e.graph, pin, output) {
                                    Ok(id) => {
                                        e.selected = Some(id);
                                        e.canvas_state.selection.clear();
                                        e.panel.fields.clear();
                                        e.record_change(title, Vec::new());
                                    }
                                    Err(error) => e.canvas_state.error = Some(error.to_string()),
                                }
                            }
                            cx.notify();
                        })),
                )
            })
            .when(promote, |d| {
                d.child(
                    div()
                        .id("promote-local")
                        .cursor_pointer()
                        .p_1()
                        .hover(|d| d.bg(rgb(style::HIGHLIGHT)))
                        .child("Promote to Local Variable…")
                        .on_click(cx.listener(move |e, _, w, cx| {
                            if let Err(error) = e.preview_promotion(pin, output, w, cx) {
                                e.clear_wire();
                                e.canvas_state.error = Some(error.to_string());
                            }
                            cx.notify();
                        })),
                )
            })
            .when(watch, |d| {
                d.child(
                    div()
                        .id("watch-graph-pin")
                        .cursor_pointer()
                        .p_1()
                        .hover(|d| d.bg(rgb(style::HIGHLIGHT)))
                        .text_color(rgb(0x8ddbaf))
                        .child(watch_label)
                        .on_click(cx.listener(move |e, _, _, cx| {
                            e.clear_wire();
                            if let Err(error) = e.toggle_graph_watch(pin, output) {
                                e.canvas_state.error = Some(error.to_string());
                            }
                            cx.notify();
                        })),
                )
            })
            .when(!links.is_empty(), |d| {
                d.child(div().p_1().child("Choose a connection"))
            });
        for (index, (link, adapter)) in links.into_iter().zip(adapters).enumerate() {
            let opposite = if menu.output { link.to } else { link.from };
            let Some(node) = self.graph.nodes.get(&opposite.node) else {
                continue;
            };
            let label = node.pin(opposite.slot, !menu.output).map_or("?", |p| p.0);
            let title = format!(
                "{} · {} (#{}.{})",
                node.display_name(),
                label,
                opposite.node.0,
                opposite.slot
            );
            list = list.child(
                div()
                    .flex()
                    .h(px(32.))
                    .items_center()
                    .child(div().flex_1().truncate().child(title))
                    .child(
                        div()
                            .id(("move-wire", index))
                            .p_1()
                            .cursor_move()
                            .hover(|d| d.bg(rgb(style::HIGHLIGHT)))
                            .child("Drag end")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |e, event: &gpui::MouseDownEvent, _, cx| {
                                    e.canvas_state.pointer = event.position;
                                    e.move_endpoint(link, output);
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id(("break-wire", index))
                            .p_1()
                            .cursor_pointer()
                            .text_color(rgb(style::ISSUE))
                            .hover(|d| d.bg(rgb(0x4a2429)))
                            .child("Disconnect")
                            .on_click(cx.listener(move |e, _, _, cx| {
                                e.disconnect_wire(link);
                                cx.notify();
                            })),
                    ),
            );
            if let Some(adapter) = adapter {
                list = list.child(
                    div()
                        .id(("wire-conversion", index))
                        .cursor_pointer()
                        .p_1()
                        .text_color(rgb(0x97d4ff))
                        .hover(|d| d.bg(rgb(style::HIGHLIGHT)))
                        .child(format!("Insert {}…", adapter.title()))
                        .on_click(cx.listener(move |e, _, _, cx| {
                            e.offer_adapter(link, Some(link), adapter.clone());
                            cx.notify();
                        })),
                );
            }
        }
        div()
            .absolute()
            .occlude()
            .w(px(width))
            .max_h(px(height))
            .left(px(menu.at[0].clamp(0., (self.bounds[0] - width).max(0.))))
            .top(px(menu.at[1].clamp(0., (self.bounds[1] - height).max(0.))))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                super::super::scroll::ScrollArea::new("wire-list", list.max_h(px(height)))
                    .axis(gpui::Axis::Vertical),
            )
    }
}
impl Editor {
    fn offer_adapter(&mut self, link: Link, moving: Option<Link>, adapter: Adapter) {
        if let Some(menu) = &mut self.canvas_state.wire_menu {
            let occupied = self.graph.links.iter().find(|l| l.to == link.to).copied();
            menu.offer = Some(Offer {
                link,
                moving,
                adapter,
                occupied,
            });
        }
    }

    fn adapter_menu(&self, offer: &Offer, at: [f32; 2], cx: &mut Context<Self>) -> gpui::Div {
        let width = self.bounds[0].clamp(1., 380.);
        let height = self.bounds[1].clamp(1., 196.);
        let adapter = &offer.adapter;
        let replace = offer.occupied.is_some() && offer.occupied != offer.moving;
        let content = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(rgb(0x252c35))
            .border_1()
            .border_color(rgb(0x536477))
            .rounded_md()
            .child(div().text_color(rgb(0x9cd6ff)).child(adapter.title()))
            .child(format!("{} → {}", adapter.source, adapter.target))
            .child(div().text_color(rgb(0xffd799)).child(adapter.note()))
            .when(replace, |d| d.child("Replaces the existing input wire."))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .id("confirm-adapter")
                            .cursor_pointer()
                            .rounded_sm()
                            .px_3()
                            .py_1()
                            .bg(rgb(0x266798))
                            .hover(|d| d.bg(rgb(0x327db7)))
                            .child("Insert node")
                            .on_click(cx.listener(|e, _, _, cx| {
                                if let Err(err) = e.apply_adapter() {
                                    e.canvas_state.error = Some(err.to_string());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("cancel-adapter")
                            .cursor_pointer()
                            .rounded_sm()
                            .px_3()
                            .py_1()
                            .bg(rgb(0x394453))
                            .hover(|d| d.bg(rgb(style::HIGHLIGHT)))
                            .child("Cancel")
                            .on_click(cx.listener(|e, _, _, cx| {
                                e.clear_wire();
                                cx.notify();
                            })),
                    ),
            );
        div()
            .absolute()
            .occlude()
            .w(px(width))
            .left(px(at[0].clamp(0., (self.bounds[0] - width).max(0.))))
            .top(px(at[1].clamp(0., (self.bounds[1] - height).max(0.))))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                super::super::scroll::ScrollArea::new("adapter-offer", content.max_h(px(height)))
                    .axis(gpui::Axis::Vertical),
            )
    }

    pub(super) fn apply_adapter(&mut self) -> Result<()> {
        let Offer {
            link,
            moving,
            adapter,
            occupied,
        } = self
            .canvas_state
            .wire_menu
            .take()
            .and_then(|m| m.offer)
            .context("Missing conversion")?;
        ensure!(
            self.graph.links.iter().find(|l| l.to == link.to).copied() == occupied,
            "Input changed. Reconnect to review the conversion."
        );
        let left = self
            .graph
            .nodes
            .get(&link.from.node)
            .context("Missing producer")?;
        let right = self
            .graph
            .nodes
            .get(&link.to.node)
            .context("Missing consumer")?;
        let a = pin_offset(left, link.from.slot, true);
        let b = pin_offset(right, link.to.slot, false);
        let [w, h] = node_size(&adapter.node()?);
        let mut pos = [(a[0] + b[0] - w) * 0.5, (a[1] + b[1] - h) * 0.5];
        // Adjacent cards may leave no room directly over the wire.
        let mut spans = self
            .graph
            .nodes
            .values()
            .filter_map(|n| {
                let [x, y] = n.position;
                let [nw, nh] = node_size(n);
                (x < pos[0] + w + 16. && pos[0] < x + nw + 16.).then_some((y, y + nh))
            })
            .collect::<Vec<_>>();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (top, bottom) in spans {
            if pos[1] < bottom + 20. && pos[1] + h + 20. > top {
                pos[1] = bottom + 20.;
            }
        }
        let id = self.graph.insert_adapter(link, moving, &adapter, pos)?;
        self.canvas_state.selection.clear();
        self.selected = Some(id);
        self.canvas_state.error = None;
        self.record_change("Insert conversion", Vec::new());
        Ok(())
    }
}
