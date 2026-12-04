use crate::graph::{Kind, LocalBinding, Node, Signal};
use crate::project::Severity;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

use super::severity_color;

const WIDTH: f32 = 158.0;
const HEADER: f32 = 28.0;
const ROW: f32 = 21.0;
const BORDER: Color32 = Color32::from_rgb(65, 73, 83);
const INK: Color32 = Color32::from_rgb(223, 231, 241);
const ACCENT: Color32 = Color32::from_rgb(91, 169, 248);

pub(super) struct Card {
    pub(super) rect: Rect,
    zoom: f32,
}

impl Card {
    pub(super) fn selector(&self) -> Rect {
        let z = self.zoom;
        Rect::from_min_max(
            self.rect.left_bottom() + vec2(6.0, -25.0) * z,
            self.rect.right_bottom() - vec2(6.0, 4.0) * z,
        )
    }
    pub(super) fn new(origin: Pos2, node: &crate::graph::Node, zoom: f32) -> Self {
        let rows =
            node.pin_count(false).max(node.pin_count(true)) + usize::from(preview(node).is_some());
        let rows = f32::from(u16::try_from(rows).unwrap_or(u16::MAX));
        let title = short_title(node);
        let characters = title.chars().take(32).count();
        let width =
            (36.0 + 7.7 * f32::from(u16::try_from(characters).unwrap_or(32))).clamp(WIDTH, 216.0);
        let rect = Rect::from_min_size(
            origin + vec2(node.position[0], node.position[1]) * zoom,
            vec2(width, HEADER + rows * ROW + 7.0) * zoom,
        );
        Self { rect, zoom }
    }

    pub(super) fn pin(&self, slot: usize, output: bool) -> Pos2 {
        let slot = f32::from(u16::try_from(slot).unwrap_or_default());
        pos2(
            if output {
                self.rect.right()
            } else {
                self.rect.left()
            },
            self.rect.top() + (HEADER + (slot + 0.65) * ROW) * self.zoom,
        )
    }

    pub(super) fn paint(
        &self,
        painter: &egui::Painter,
        node: &crate::graph::Node,
        selected: bool,
        severity: Option<Severity>,
        choices: Option<&super::ValueChoices>,
        connected: impl Fn(usize, bool) -> bool,
    ) {
        let z = self.zoom;
        painter.rect_filled(
            self.rect.translate(vec2(0.0, 4.0 * z)),
            4,
            Color32::from_black_alpha(65),
        );
        painter.rect_filled(self.rect, 5, Color32::from_rgb(26, 31, 38));
        let header = Rect::from_min_size(self.rect.min, vec2(self.rect.width(), HEADER * z));
        let header_color = match node.kind {
            Kind::Start | Kind::RustAction(crate::graph::RustAction::FunctionReturn { .. }) => {
                Color32::from_rgb(130, 45, 51)
            }
            Kind::Print
            | Kind::Branch
            | Kind::RustIf
            | Kind::RustElseIf
            | Kind::RustMatch(_)
            | Kind::RustLoop
            | Kind::Loop(_, _)
            | Kind::RustLetElse => Color32::from_rgb(38, 69, 95),
            Kind::Literal
            | Kind::Unit
            | Kind::Integer
            | Kind::Text
            | Kind::Boolean
            | Kind::RustFunctionResult => Color32::from_rgb(42, 76, 68),
            Kind::RustSyntax if node.pin_count(false) == 0 => Color32::from_rgb(42, 76, 68),
            Kind::RustSyntax => Color32::from_rgb(36, 79, 108),
            Kind::Operator(_) | Kind::RustAssign(_, _) => Color32::from_rgb(76, 58, 111),
            Kind::Add
            | Kind::Less
            | Kind::Greater
            | Kind::Equal
            | Kind::NotEqual
            | Kind::LessEqual
            | Kind::GreaterEqual => Color32::from_rgb(76, 58, 111),
            Kind::JsonOp(_)
            | Kind::HttpAction(_)
            | Kind::HttpRoute(_)
            | Kind::HttpResponse(_)
            | Kind::HttpRouter
            | Kind::HttpRegister
            | Kind::HttpBind
            | Kind::HttpJsonObject
            | Kind::HttpJsonRead
            | Kind::HttpServe => Color32::from_rgb(31, 87, 103),
            Kind::Variant(_) => Color32::from_rgb(60, 79, 107),
            Kind::RustExpr
            | Kind::RustBlock
            | Kind::RustCall
            | Kind::RustCallExec
            | Kind::RustStatement
            | Kind::RustAction(_)
            | Kind::RustLet
            | Kind::VariableSet
            | Kind::Println
            | Kind::RustInvoke => Color32::from_rgb(105, 64, 44),
        };
        painter.rect_filled(
            header,
            egui::CornerRadius {
                nw: 4,
                ne: 4,
                sw: 0,
                se: 0,
            },
            header_color,
        );
        painter.rect_filled(
            Rect::from_min_size(
                header.min + vec2(3.0 * z, 0.0),
                vec2((header.width() - 6.0 * z).max(0.0), 2.0 * z),
            ),
            1,
            header_color.gamma_multiply(1.38),
        );
        painter.rect_stroke(
            self.rect,
            4,
            Stroke::new(
                if selected || severity.is_some() {
                    2.0
                } else {
                    1.0_f32
                },
                if selected {
                    ACCENT
                } else {
                    severity.map_or(BORDER, severity_color)
                },
            ),
            StrokeKind::Inside,
        );
        let mut title_clip = header.shrink2(vec2(8.0 * z, 0.0));
        if let Some(severity) = severity {
            let badge = header.right_center() - vec2(12.0 * z, 0.0);
            let radius = (8.0 * z).max(2.0);
            painter.circle_filled(badge, radius, severity_color(severity));
            if z >= 0.5 {
                painter.text(
                    badge,
                    Align2::CENTER_CENTER,
                    "!",
                    FontId::proportional(12.0 * z),
                    Color32::from_gray(24),
                );
            }
            title_clip.max.x = (badge.x - radius - 4.0 * z).max(title_clip.min.x);
        }
        let title = match node.kind {
            _ if let Some(group) = choices => format!("{} · {}", group.category, group.ty).into(),
            _ => short_title(node),
        };
        let marker = header.left_center() + vec2(10.0 * z, 0.0);
        let radius = 3.0 * z;
        if node.kind == Kind::Start || node.pin(0, false).is_some_and(|(_, s)| s == Signal::Flow) {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    marker + vec2(-radius, -radius),
                    marker + vec2(radius, 0.0),
                    marker + vec2(-radius, radius),
                ],
                INK,
                Stroke::NONE,
            ));
        } else {
            painter.circle_stroke(marker, radius, Stroke::new(z.max(0.8), INK));
        }
        let left = header.left() + 20.0 * z;
        let mut job = egui::text::LayoutJob::simple_singleline(
            title.into_owned(),
            FontId::proportional(readable_size(13.5, z)),
            INK,
        );
        job.wrap.max_width = (title_clip.right() - left).max(1.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = painter.layout_job(job);
        painter.with_clip_rect(title_clip).galley(
            pos2(left, header.center().y - galley.size().y / 2.0),
            galley,
            INK,
        );
        for output in [false, true] {
            for slot in 0..node.pin_count(output) {
                let Some((label, signal)) = node.pin(slot, output) else {
                    continue;
                };
                let p = self.pin(slot, output);
                if signal == Signal::Flow {
                    let points = vec![
                        p + vec2(-3.0, -4.0) * z,
                        p + vec2(4.0, 0.0) * z,
                        p + vec2(-3.0, 4.0) * z,
                    ];
                    painter.add(egui::Shape::convex_polygon(points, INK, Stroke::NONE));
                } else {
                    let color = pin_color(signal);
                    let fill = if connected(slot, output) {
                        color
                    } else {
                        Color32::from_rgb(26, 31, 38)
                    };
                    painter.circle_filled(p, 4.3 * z, fill);
                    painter.circle_stroke(p, 4.3 * z, Stroke::new((1.5 * z).max(1.0), color));
                }
                let entry = output.then(|| node.entry_input(slot)).flatten();
                let label_rect = if entry.is_some()
                    || (output && slot > 0 && matches!(node.kind, Kind::RustMatch(_)))
                {
                    self.rect.shrink(7.0 * z)
                } else if output {
                    Rect::from_min_max(self.rect.center_top(), self.rect.right_bottom())
                } else {
                    Rect::from_min_max(self.rect.left_top(), self.rect.center_bottom())
                };
                let typed_label;
                let label = if output && let Some(group) = choices {
                    &group.ty
                } else if let Some(input) = entry.filter(|input| !input.rust_type.is_empty()) {
                    typed_label = format!("{}: {}", input.name, input.rust_type);
                    typed_label.as_str()
                } else {
                    label
                };
                painter.with_clip_rect(label_rect).text(
                    p + vec2(if output { -12.0 } else { 12.0 } * z, 0.0),
                    if output {
                        Align2::RIGHT_CENTER
                    } else {
                        Align2::LEFT_CENTER
                    },
                    label.lines().next().unwrap_or_default(),
                    FontId::proportional(readable_size(12.0, z)),
                    INK,
                );
            }
        }
        if let Some(group) = choices
            && let Some(name) = group.selected(node)
        {
            let rect = self.selector();
            painter.rect_filled(rect, 3.0 * z, Color32::from_gray(52));
            let mut clip = rect;
            clip.max.x -= 17.0 * z;
            painter.with_clip_rect(clip).text(
                rect.left_center() + vec2(5.0 * z, 0.0),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(11.0 * z),
                INK,
            );
            let p = rect.right_center() - vec2(8.0 * z, 0.0);
            painter.add(egui::Shape::convex_polygon(
                vec![
                    p + vec2(-4.0, -2.0) * z,
                    p + vec2(4.0, -2.0) * z,
                    p + vec2(0.0, 3.0) * z,
                ],
                INK,
                Stroke::NONE,
            ));
        } else if let Some(preview) = preview(node) {
            let row = node.pin_count(false).max(node.pin_count(true));
            let font = if node.local_binding.is_some() || matches!(node.kind, Kind::Loop(_, _)) {
                FontId::proportional(11.0 * z)
            } else {
                FontId::monospace(11.0 * z)
            };
            painter.with_clip_rect(self.rect.shrink(8.0 * z)).text(
                self.pin(row, false) + vec2(12.0 * z, 0.0),
                Align2::LEFT_CENTER,
                preview,
                font,
                INK,
            );
        } else if !node.value.is_empty() && node.pin_count(false) == 0 {
            let preview: String = node
                .value
                .chars()
                .take(if matches!(node.kind, Kind::HttpRoute(_)) {
                    10
                } else {
                    12
                })
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            painter.with_clip_rect(self.rect.shrink(7.0 * z)).text(
                self.pin(0, false) + vec2(12.0 * z, 0.0),
                Align2::LEFT_CENTER,
                preview,
                FontId::monospace(11.0 * z),
                INK,
            );
        }
    }
}

fn short_title(node: &Node) -> std::borrow::Cow<'_, str> {
    if let Kind::HttpAction(crate::graph::HttpAction::AddRoute(method)) = node.kind {
        return format!("{} {}", method.label(), node.value).into();
    }
    if let Kind::HttpRoute(method) = node.kind {
        return method.label().into();
    }
    let title = node.display_name();
    if let Some(function) = &node.function
        && let Some((parent, name)) = function.path.rsplit_once("::")
        && let Some(owner) = parent.rsplit("::").next()
        && !matches!(owner, "self" | "crate" | "super")
    {
        return format!("{name} · {owner}").into();
    }
    if let Some((kind, path)) = title.split_once(" · ")
        && matches!(kind, "Result" | "Call" | "Method" | "Macro" | "Build")
        && let Some((parent, name)) = path.rsplit_once("::")
    {
        let owner = parent.rsplit("::").next().unwrap_or(parent);
        return format!("{name} · {owner}").into();
    }
    if node.kind == Kind::RustFunctionResult && node.function.is_some() {
        return format!("Result · {title}").into();
    }
    title
}

fn readable_size(points: f32, zoom: f32) -> f32 {
    (points * zoom).max((16.0 * zoom).min(10.5))
}

fn preview(node: &Node) -> Option<&str> {
    match node.kind {
        Kind::HttpAction(crate::graph::HttpAction::AddRoute(_)) => {
            return Some(if node.http_handler.is_empty() {
                "Choose handler…"
            } else {
                &node.http_handler
            });
        }
        Kind::HttpAction(crate::graph::HttpAction::Serve) => return Some(&node.value),
        _ => {}
    }
    if node.kind == Kind::RustSyntax && node.name().starts_with("Get · ") {
        return None;
    }
    if let Some(binding) = &node.local_binding {
        return Some(match binding {
            LocalBinding::Named { .. } if node.kind == Kind::RustLet => "Initialize",
            LocalBinding::Named { name, .. } => name,
            LocalBinding::Pattern(_) => "Destructure",
        });
    }
    if matches!(node.kind, Kind::Loop(_, _)) {
        return (!node.loop_label.is_empty()).then_some(node.loop_label.as_str());
    }
    matches!(
        node.kind,
        Kind::Literal
            | Kind::RustStatement
            | Kind::RustAction(_)
            | Kind::RustLet
            | Kind::RustLetElse
            | Kind::RustIf
            | Kind::RustElseIf
            | Kind::RustLoop
            | Kind::RustExpr
            | Kind::RustSyntax
            | Kind::RustMatch(_)
            | Kind::RustInvoke
    )
    .then(|| node.value.lines().next())
    .flatten()
    .filter(|line| !line.is_empty())
}

pub(super) fn pin_color(signal: Signal) -> Color32 {
    match signal {
        Signal::Flow => INK,
        Signal::Json | Signal::JsonInput => Color32::from_rgb(247, 190, 90),
        Signal::Router | Signal::Route | Signal::Listener => Color32::from_rgb(100, 211, 234),
        Signal::Float | Signal::Int => Color32::from_rgb(112, 222, 187),
        Signal::Text => Color32::from_rgb(239, 159, 218),
        Signal::Bool => Color32::from_rgb(239, 101, 109),
        Signal::Rust => Color32::from_rgb(93, 178, 229),
        Signal::Value => Color32::from_rgb(169, 180, 214),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        canvas::{Hit, PinHints, hover},
        graph::Pin,
        project::reverse::Functions,
    };

    #[test]
    fn http_call_stays_identifiable_when_selected_or_flagged() -> anyhow::Result<()> {
        let source =
            "fn endpoint(status: u16) { let _code = axum::http::StatusCode::from_u16(status); }";
        let (graph, _) = Functions::parse(source)?.items[0].graph_with_spans(source)?;
        let (&id, node) = graph
            .nodes
            .iter()
            .find(|(_, n)| n.call_name() == Some("from_u16"))
            .ok_or_else(|| anyhow::anyhow!("HTTP constructor missing"))?;
        let ctx = egui::Context::default();
        for zoom in [0.65, 1.0] {
            for (selected, severity) in [(false, None), (true, None), (true, Some(Severity::Error))]
            {
                let frame = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        Card::new(Pos2::ZERO, node, zoom).paint(
                            ui.painter(),
                            node,
                            selected,
                            severity,
                            None,
                            |_, _| true,
                        );
                        hover::show(ui, &graph, Hit::Body(id), &PinHints::default());
                        hover::show(
                            ui,
                            &graph,
                            Hit::Output(Pin {
                                node: crate::graph::NodeId(0),
                                slot: 1,
                            }),
                            &PinHints::default(),
                        );
                    });
                });
                let labels: Vec<_> = frame
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text()),
                        _ => None,
                    })
                    .collect();
                assert!(labels.iter().any(|s| s.starts_with("from_u16")));
                assert!(
                    labels
                        .iter()
                        .any(|s| s.contains("axum::http::StatusCode::from_u16"))
                );
                assert!(labels.contains(&"u16"));
                assert_eq!(labels.contains(&"!"), severity.is_some());
            }
        }
        Ok(())
    }
}
