use super::*;
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Table {
    Events,
    Recent,
    Values,
    Frames,
    Locals,
    Points,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Col {
    Event,
    Kind,
    Function,
    Node,
    Call,
    Duration,
    Name,
    Value,
    Type,
    Depth,
    File,
    Line,
    Enabled,
    Target,
    Status,
    Condition,
}

impl Col {
    fn title(self) -> &'static str {
        match self {
            Self::Event => "EVENT",
            Self::Kind => "KIND",
            Self::Function => "FUNCTION",
            Self::Node => "NODE",
            Self::Call => "CALL",
            Self::Duration => "DURATION",
            Self::Name => "NAME",
            Self::Value => "VALUE",
            Self::Type => "TYPE",
            Self::Depth => "FRAME",
            Self::File => "FILE",
            Self::Line => "LINE",
            Self::Enabled => "ENABLED",
            Self::Target => "TARGET",
            Self::Status => "STATUS",
            Self::Condition => "CONDITION / LOG",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Sort {
    pub column: Col,
    descending: bool,
}
impl Sort {
    fn initial(table: Table) -> Self {
        match table {
            Table::Events | Table::Recent | Table::Values => Self {
                column: Col::Event,
                descending: true,
            },
            Table::Frames => Self {
                column: Col::Depth,
                descending: false,
            },
            Table::Locals => Self {
                column: Col::Name,
                descending: false,
            },
            Table::Points => Self {
                column: Col::File,
                descending: false,
            },
        }
    }
    fn clicked(self, column: Col) -> Self {
        Self {
            column,
            descending: self.column == column && !self.descending,
        }
    }
    pub fn order(self, order: Ordering) -> Ordering {
        if self.descending {
            order.reverse()
        } else {
            order
        }
    }
    pub fn optional<T: Ord>(self, a: Option<T>, b: Option<T>) -> Ordering {
        match (a, b) {
            (Some(x), Some(y)) => self.order(x.cmp(&y)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => Ordering::Equal,
        }
    }
    pub fn events(self, rows: &mut [Entry]) {
        rows.sort_by(|a, b| {
            self.order(match self.column {
                Col::Event => a.seq.cmp(&b.seq),
                Col::Kind => a.kind.cmp(b.kind),
                Col::Function => text(&a.function, &b.function),
                Col::Node => text(&a.node, &b.node).then_with(|| text(&a.detail, &b.detail)),
                Col::Call => a.call.cmp(&b.call),
                Col::Duration => return self.optional(a.duration, b.duration),
                _ => Ordering::Equal,
            })
        });
    }
}
pub(super) fn text(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}

// Compare displayed numbers numerically. Keep non-numeric values in their own
// group so mixed types still form a total order.
pub(super) fn value(a: &str, b: &str) -> Ordering {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => {
            x.total_cmp(&y)
                .then_with(|| match (a.parse::<i128>(), b.parse::<i128>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), _) => Ordering::Less,
                    (_, Ok(_)) => Ordering::Greater,
                    _ => text(a, b),
                })
        }
        (Ok(_), _) => Ordering::Less,
        (_, Ok(_)) => Ordering::Greater,
        _ => text(a, b),
    }
}
impl TraceWorkbench {
    pub(super) fn sort(&self, table: Table) -> Sort {
        self.sorts
            .get(&table)
            .copied()
            .unwrap_or_else(|| Sort::initial(table))
    }
    pub(super) fn header(
        &self,
        table: Table,
        cols: &[(Col, f32)],
        cx: &mut Context<Editor>,
    ) -> Div {
        let sort = self.sort(table);
        let mut header = heading();
        for &(col, width) in cols {
            let active = sort.column == col;
            let marker = if !active {
                ""
            } else if sort.descending {
                " ↓"
            } else {
                " ↑"
            };
            header = header.child(
                row(28.)
                    .when(width > 0., |r| r.w(px(width)).flex_shrink_0())
                    .when(width == 0., |r| r.flex_1())
                    .id(format!("sort-{table:?}-{col:?}"))
                    .cursor_pointer()
                    .text_color(rgb(if active {
                        theme::ACCENT_TEXT
                    } else {
                        theme::QUIET
                    }))
                    .hover(|s| s.text_color(rgb(theme::TEXT)).bg(rgb(theme::HOVER)))
                    .child(div().truncate().child(format!("{}{marker}", col.title())))
                    .on_click(cx.listener(move |e, _, _, cx| {
                        e.trace_workbench.sorts.insert(table, sort.clicked(col));
                        match table {
                            Table::Events => e
                                .trace_workbench
                                .events
                                .scroll_to_item(0, ScrollStrategy::Top),
                            Table::Recent => e
                                .trace_workbench
                                .recent
                                .scroll_to_item(0, ScrollStrategy::Top),
                            Table::Values => e.data_flow_scroll.set_offset(Default::default()),
                            Table::Frames => e.call_stack_scroll.set_offset(Default::default()),
                            Table::Points => e.breakpoint_scroll.set_offset(Default::default()),
                            Table::Locals => e
                                .trace_workbench
                                .locals_scroll
                                .set_offset(Default::default()),
                        }
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        header
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_times_stay_last_and_numeric_values_sort_by_magnitude() {
        let asc = Sort::initial(Table::Events).clicked(Col::Duration);
        let mut times = [None, Some(1100), Some(20), Some(0)];
        times.sort_by(|&a, &b| asc.optional(a, b));
        assert_eq!(times, [Some(0), Some(20), Some(1100), None]);
        let desc = asc.clicked(Col::Duration);
        times.sort_by(|&a, &b| desc.optional(a, b));
        assert_eq!(times, [Some(1100), Some(20), Some(0), None]);
        let mut values = [
            "10",
            "-3",
            "2",
            "text",
            "0.5",
            "9007199254740993",
            "9007199254740992",
        ];
        values.sort_by(|a, b| value(a, b));
        assert_eq!(
            values,
            [
                "-3",
                "0.5",
                "2",
                "10",
                "9007199254740992",
                "9007199254740993",
                "text"
            ]
        );
    }
}
