//! Graphite workbench tokens and compact, resolution-independent line icons.
use gpui::{IntoElement, PathBuilder, Styled, canvas, point, px, rgb};

pub(super) const BG: u32 = 0x1b1b1d;
pub(super) const DOCK: u32 = 0x242426;
pub(super) const STRIP: u32 = 0x202022;
pub(super) const BAR: u32 = 0x28282a;
pub(super) const BORDER: u32 = 0x343437;
pub(super) const SUBTLE: u32 = 0x2c2d30;
pub(super) const TEXT: u32 = 0xebebed;
pub(super) const BODY: u32 = 0xd0d1d4;
pub(super) const QUIET: u32 = 0xa2a5ac;
pub(super) const MUTED: u32 = 0x82858e;
pub(super) const ACCENT: u32 = 0x80b5f0;
pub(super) const ACCENT_TEXT: u32 = 0xc0dcfc;
pub(super) const ACCENT_BG: u32 = 0x293b50;
pub(super) const RUN: u32 = 0x98d7a7;
pub(super) const RUN_BG: u32 = 0x233b2e;
pub(super) const FIELD: u32 = 0x191a1c;
pub(super) const CARD: u32 = 0x252527;
pub(super) const HOVER: u32 = 0x34373d;

pub(super) const ACCENT_HOVER: u32 = 0x344c65;
pub(super) const RUN_HOVER: u32 = 0x2d4e3c;
pub(super) const WARNING: u32 = 0xffce83;
pub(super) const WARNING_BG: u32 = 0x423824;
pub(super) const ERROR: u32 = 0xff9297;
pub(super) const ERROR_TEXT: u32 = 0xffb4a9;
pub(super) const ERROR_BG: u32 = 0x493239;
pub(super) const ERROR_HOVER: u32 = 0x5a3d43;
pub(super) const EDGE: u32 = 0x505358;
pub(super) const FIELD_BORDER: u32 = 0x40454b;
pub(super) const STRONG_ACCENT: u32 = 0x3475a9;
pub(super) const SCROLL_THUMB: u32 = 0x666971;
pub(super) const SELECTION: u32 = (ACCENT << 8) | 0x4d;

pub(super) const CONTROL_RADIUS: f32 = 5.;
pub(super) const PANEL_RADIUS: f32 = 6.;

pub(super) const RAIL_WIDTH: f32 = 52.;
pub(super) const HEADER_HEIGHT: f32 = 94.;
pub(super) const FILE_TABS_HEIGHT: f32 = 43.;
pub(super) const GRAPH_TOOLS_HEIGHT: f32 = 47.;
pub(super) const FOOTER_HEIGHT: f32 = 42.;
pub(super) const SPLITTER: f32 = 4.;
pub(super) const LEFT_DEFAULT: f32 = 256.;
pub(super) const RIGHT_DEFAULT: f32 = 410.;
pub(super) const EXPLORER_DEFAULT: f32 = 352.;

#[derive(Clone, Copy)]
#[allow(
    dead_code,
    reason = "The shared icon set also covers inactive, optional workbench views"
)]
pub(super) enum Icon {
    Logo,
    File,
    Folder,
    Open,
    Download,
    Save,
    Undo,
    Redo,
    Run,
    Stop,
    Check,
    Debug,
    Trace,
    Library,
    Search,
    Dock,
    PanelLeft,
    PanelRight,
    More,
    Close,
    Down,
    Up,
    Right,
    Back,
    Plus,
    Minus,
    Fit,
    Arrange,
    Graph,
    Function,
    Target,
    Console,
    Alert,
    Link,
    Read,
    Edit,
    Refresh,
    Code,
    Wrap,
    Copy,
    ClearLog,
    Keyboard,
    FollowOutput,
    Lock,
    Collection,
    Branch,
    Pin,
    Sort,
    External,
    Book,
}

const BOX: &[(f32, f32)] = &[(4., 4.), (16., 4.), (16., 16.), (4., 16.), (4., 4.)];
const FOLDER: &[(f32, f32)] = &[
    (3., 15.5),
    (3., 5.5),
    (8.5, 5.5),
    (10.5, 7.5),
    (17., 7.5),
    (17., 15.5),
    (3., 15.5),
];

impl Icon {
    fn lines(self) -> &'static [&'static [(f32, f32)]] {
        match self {
            Self::ClearLog => &[
                &[(3.,6.),(17.,6.)], &[(5.,6.),(6.,17.),(14.,17.),(15.,6.)],
                &[(8.,6.),(8.,3.),(12.,3.),(12.,6.)], &[(9.,9.),(9.,14.)], &[(11.,9.),(11.,14.)],
            ],
            Self::Keyboard => &[
                &[(1.,4.),(19.,4.),(19.,16.),(1.,16.),(1.,4.)],
                &[(4.,8.),(5.,8.)], &[(8.,8.),(9.,8.)], &[(12.,8.),(13.,8.)], &[(15.,8.),(16.,8.)],
                &[(6.,12.),(14.,12.)],
            ],
            Self::FollowOutput => &[&[(10.,3.),(10.,13.)], &[(5.,8.),(10.,13.),(15.,8.)], &[(3.,17.),(17.,17.)]],
            Self::Logo => &[
                &[
                    (3., 5.),
                    (8., 5.),
                    (11., 8.),
                    (17., 8.),
                    (17., 15.),
                    (12., 15.),
                    (8., 12.),
                    (3., 12.),
                    (3., 5.),
                ],
                &[(6., 8.5), (8., 8.5)],
                &[(12., 11.5), (14., 11.5)],
            ],
            Self::File => &[
                &[
                    (5., 3.),
                    (11., 3.),
                    (15., 7.),
                    (15., 17.),
                    (5., 17.),
                    (5., 3.),
                ],
                &[(11., 3.), (11., 7.), (15., 7.)],
            ],
            Self::Folder => &[FOLDER],
            Self::Open => &[
                &[
                    (3., 15.5),
                    (3., 5.5),
                    (8., 5.5),
                    (10., 7.5),
                    (16., 7.5),
                    (16., 9.5),
                ],
                &[(3., 15.5), (5., 9.5), (18., 9.5), (16., 15.5), (3., 15.5)],
            ],
            Self::Save => &[
                &[
                    (4., 4.),
                    (14., 4.),
                    (16., 6.),
                    (16., 16.),
                    (4., 16.),
                    (4., 4.),
                ],
                &[(7., 4.), (7., 8.5), (13., 8.5), (13., 4.)],
                &[(7., 16.), (7., 12.), (13., 12.), (13., 16.)],
            ],
            Self::Undo => &[
                &[(7., 5.), (3., 9.), (7., 13.)],
                &[(3., 9.), (12., 9.), (15., 10.), (16., 12.), (16., 15.)],
            ],
            Self::Redo => &[
                &[(13., 5.), (17., 9.), (13., 13.)],
                &[(17., 9.), (8., 9.), (5., 10.), (4., 12.), (4., 15.)],
            ],
            Self::Run => &[&[(7., 4.5), (16., 10.), (7., 15.5)]],
            Self::Stop => &[&[(5., 5.), (15., 5.), (15., 15.), (5., 15.)]],
            Self::Check => &[&[(4., 10.), (8., 14.), (16., 6.)]],
            Self::Debug => &[
                &[
                    (6.5, 8.),
                    (13.5, 8.),
                    (13.5, 13.),
                    (12., 15.5),
                    (8., 15.5),
                    (6.5, 13.),
                    (6.5, 8.),
                ],
                &[
                    (7.5, 8.),
                    (7.5, 6.),
                    (9., 4.5),
                    (11., 4.5),
                    (12.5, 6.),
                    (12.5, 8.),
                ],
                &[(10., 8.), (10., 15.5)],
                &[(6.5, 9.5), (4., 7.)],
                &[(13.5, 9.5), (16., 7.)],
                &[(6.5, 12.), (3.5, 12.)],
                &[(13.5, 12.), (16.5, 12.)],
                &[(7., 14.), (4.5, 16.)],
                &[(13., 14.), (15.5, 16.)],
            ],
            Self::Trace => &[&[
                (3., 10.),
                (6., 10.),
                (8., 6.),
                (11., 14.),
                (13., 10.),
                (17., 10.),
            ]],
            Self::Library => &[
                &[(4., 4.), (16., 4.), (16., 8.), (4., 8.), (4., 4.)],
                &[(4., 12.), (16., 12.), (16., 16.), (4., 16.), (4., 12.)],
                &[(7., 6.), (8., 6.)],
                &[(7., 14.), (8., 14.)],
            ],
            Self::Search => &[
                &[
                    (12., 4.5),
                    (9., 3.7),
                    (6.5, 4.5),
                    (4.5, 6.5),
                    (3.7, 9.),
                    (4.5, 11.5),
                    (6.5, 13.5),
                    (9., 14.3),
                    (11.5, 13.5),
                    (13.5, 11.5),
                    (14.3, 9.),
                    (13.5, 6.5),
                    (12., 4.5),
                ],
                &[(12.8, 12.8), (16.5, 16.5)],
            ],
            Self::Dock => &[BOX, &[(4., 11.), (16., 11.)]],
            Self::PanelLeft => &[BOX, &[(8., 4.), (8., 16.)]],
            Self::PanelRight => &[BOX, &[(12., 4.), (12., 16.)]],
            Self::More => &[
                &[(4.5, 10.), (5.5, 10.)],
                &[(9.5, 10.), (10.5, 10.)],
                &[(14.5, 10.), (15.5, 10.)],
            ],
            Self::Close => &[&[(6., 6.), (14., 14.)], &[(14., 6.), (6., 14.)]],
            Self::Down => &[&[(6., 8.), (10., 12.), (14., 8.)]],
            Self::Up => &[&[(6., 12.), (10., 8.), (14., 12.)]],
            Self::Right => &[&[(8., 6.), (12., 10.), (8., 14.)]],
            Self::Back => &[&[(16., 10.), (4., 10.), (9., 5.)], &[(4., 10.), (9., 15.)]],
            Self::Download => &[&[(10., 3.), (10., 13.), (6., 9.)], &[(10., 13.), (14., 9.)], &[(3., 13.), (3., 17.), (17., 17.), (17., 13.)]],
            Self::Plus => &[&[(5., 10.), (15., 10.)], &[(10., 5.), (10., 15.)]],
            Self::Minus => &[&[(5., 10.), (15., 10.)]],
            Self::Fit => &[
                &[(8., 4.), (4., 4.), (4., 8.)],
                &[(12., 4.), (16., 4.), (16., 8.)],
                &[(4., 12.), (4., 16.), (8., 16.)],
                &[(12., 16.), (16., 16.), (16., 12.)],
            ],
            Self::Arrange => &[
                &[(3., 4.), (8., 4.), (8., 8.), (3., 8.), (3., 4.)],
                &[(12., 4.), (17., 4.), (17., 8.), (12., 8.), (12., 4.)],
                &[(3., 12.), (8., 12.), (8., 16.), (3., 16.), (3., 12.)],
                &[(12., 12.), (17., 12.), (17., 16.), (12., 16.), (12., 12.)],
                &[(8., 6.), (12., 6.)],
                &[(5.5, 8.), (5.5, 12.)],
                &[(14.5, 8.), (14.5, 12.)],
            ],
            Self::Graph => &[
                &[(4., 5.), (8., 5.), (8., 9.), (4., 9.), (4., 5.)],
                &[(12., 11.), (16., 11.), (16., 15.), (12., 15.), (12., 11.)],
                &[(8., 7.), (14., 7.), (14., 11.)],
            ],
            Self::Function => &[
                &[
                    (14., 4.),
                    (12., 4.),
                    (10., 5.2),
                    (8.5, 13.5),
                    (7., 16.),
                    (4.5, 16.),
                ],
                &[(6.5, 9.), (13.5, 9.)],
            ],
            Self::Target => &[BOX, &[(7., 10.), (13., 10.)], &[(10., 7.), (10., 13.)]],
            Self::Console => &[
                &[(3., 5.), (17., 5.), (17., 15.), (3., 15.), (3., 5.)],
                &[(6., 8.), (8., 10.), (6., 12.)],
                &[(10., 12.), (14., 12.)],
            ],
            Self::Alert => &[
                &[(10., 4.), (17., 16.), (3., 16.), (10., 4.)],
                &[(10., 8.), (10., 11.)],
                &[(9.8, 13.5), (10.2, 13.5)],
            ],
            Self::Code => &[&[(6.,6.),(2.,10.),(6.,14.)],&[(14.,6.),(18.,10.),(14.,14.)],&[(12.,3.),(8.,17.)]],
            Self::Wrap => &[&[(3.,5.),(17.,5.)],&[(3.,10.),(15.,10.),(17.,11.),(17.,14.),(15.,15.),(11.,15.)],&[(13.,12.),(10.,15.),(13.,18.)],&[(3.,15.),(6.,15.)]],
            Self::Copy => &[&[(8.,7.),(17.,7.),(17.,17.),(8.,17.),(8.,7.)],&[(5.,13.),(3.,13.),(3.,3.),(12.,3.),(12.,5.)]],
            Self::Lock => &[&[(5.,9.),(15.,9.),(15.,17.),(5.,17.),(5.,9.)],&[(7.,9.),(7.,5.),(9.,3.),(11.,3.),(13.,5.),(13.,9.)]],
            Self::Read => &[
                &[(2.,10.), (5.,7.), (8.,5.5), (12.,5.5), (15.,7.), (18.,10.), (15.,13.), (12.,14.5), (8.,14.5), (5.,13.), (2.,10.)],
                &[(8.,10.),(9.,8.3),(11.,8.3),(12.,10.),(11.,11.7),(9.,11.7),(8.,10.)],
            ],
            Self::Edit => &[&[(4.,16.),(5.,12.),(14.,3.),(17.,6.),(8.,15.),(4.,16.)],&[(12.,5.),(15.,8.)]],
            Self::Refresh => &[&[(3.,9.),(5.,5.),(9.,3.),(13.,4.),(16.,7.),(17.,11.),(15.,15.),(11.,17.),(7.,16.),(4.,14.)],&[(3.,4.),(3.,9.),(8.,9.)]],
            Self::Link => &[
                &[
                    (8., 7.),
                    (6., 7.),
                    (4., 8.),
                    (3.5, 10.),
                    (4., 12.),
                    (6., 13.),
                    (8., 13.),
                ],
                &[
                    (12., 7.),
                    (14., 7.),
                    (16., 8.),
                    (16.5, 10.),
                    (16., 12.),
                    (14., 13.),
                    (12., 13.),
                ],
                &[(7., 10.), (13., 10.)],
            ],
            Self::Branch => &[
                &[(5., 2.), (5., 13.)],
                &[(7., 15.), (12., 13.), (14., 11.), (15., 7.)],
                &[(3., 13.), (7., 13.), (7., 17.), (3., 17.), (3., 13.)],
                &[(13., 3.), (17., 3.), (17., 7.), (13., 7.), (13., 3.)],
            ],
            Self::Pin => &[
                &[(12., 2.), (18., 8.)],
                &[(13., 3.), (8., 8.), (4., 8.), (3., 9.), (11., 17.), (12., 16.), (12., 12.), (17., 7.)],
                &[(7., 13.), (2., 18.)],
            ],
            Self::Sort => &[
                &[(2., 4.), (13., 4.)], &[(2., 9.), (10., 9.)], &[(2., 14.), (7., 14.)],
                &[(15., 7.), (15., 17.)], &[(11., 13.), (15., 17.), (19., 13.)],
            ],
            Self::Book => &[&[(10., 5.), (7., 3.5), (2., 3.5), (2., 15.), (7., 15.), (10., 17.), (13., 15.), (18., 15.), (18., 3.5), (13., 3.5), (10., 5.), (10., 17.)]],
            Self::External => &[&[(5., 15.), (15., 5.)], &[(5., 5.), (15., 5.), (15., 15.)]],
            Self::Collection => &[
                &[(5., 5.), (8., 5.), (8., 8.), (5., 8.), (5., 5.)],
                &[(12., 5.), (15., 5.), (15., 8.), (12., 8.), (12., 5.)],
                &[(5., 12.), (8., 12.), (8., 15.), (5., 15.), (5., 12.)],
                &[(12., 12.), (15., 12.), (15., 15.), (12., 15.), (12., 12.)],
            ],
        }
    }
}

pub(super) fn glyph(icon: Icon, tint: u32) -> impl IntoElement {
    sized_glyph(icon, tint, 18.)
}

pub(super) fn sized_glyph(icon: Icon, tint: u32, size: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let filled = matches!(icon, Icon::Run | Icon::Stop);
            let mut path = if filled {
                PathBuilder::fill()
            } else {
                PathBuilder::stroke(px(1.25 * size / 18.))
            };
            let at = |(x, y)| bounds.origin + point(px(x * size / 20.), px(y * size / 20.));
            for line in icon.lines() {
                if let Some((&first, rest)) = line.split_first() {
                    path.move_to(at(first));
                    for &p in rest {
                        path.line_to(at(p));
                    }
                    if filled {
                        path.close();
                    }
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(tint));
            }
        },
    )
    .size(px(size))
    .flex_shrink_0()
}

/// Keep the saved widths; cap their presentation together when the viewport is
/// small so the graph remains usable. Resizing back restores the original widths.
pub(super) fn dock_widths(viewport: f32, left: Option<f32>, right: Option<f32>) -> [f32; 2] {
    let total = viewport.max(1.) - RAIL_WIDTH;
    let gutter = left.is_some() as u8 as f32 * SPLITTER + right.is_some() as u8 as f32 * SPLITTER;
    let graph_min = (total * 0.42).max(300.);
    let budget = (total - gutter - graph_min).max(0.);
    let stored = [
        left.map_or(0., |width| width.max(160.)),
        right.map_or(0., |width| width.max(220.)),
    ];
    let minimum = [left.map_or(0., |_| 160.), right.map_or(0., |_| 220.)];
    let min_sum = minimum.iter().sum::<f32>();
    if budget < min_sum {
        let scale = budget / min_sum.max(1.);
        return minimum.map(|width| width * scale);
    }
    let extra = [stored[0] - minimum[0], stored[1] - minimum[1]];
    let scale = ((budget - min_sum) / extra.iter().sum::<f32>().max(1.)).min(1.);
    [minimum[0] + extra[0] * scale, minimum[1] + extra[1] * scale]
}

pub(super) fn drawer_height(viewport: f32, open: bool, preferred: f32) -> f32 {
    if !open {
        return 0.;
    }
    let maximum = (viewport - HEADER_HEIGHT - FOOTER_HEIGHT - 235.).max(100.);
    preferred.clamp(100., maximum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_first_docks_keep_the_design_and_saved_widths() {
        assert_eq!(
            dock_widths(2560., Some(LEFT_DEFAULT), Some(RIGHT_DEFAULT)),
            [256., 410.]
        );
        assert_eq!(dock_widths(2560., Some(311.), Some(437.)), [311., 437.]);
        assert_eq!(dock_widths(1280., None, Some(330.)), [0., 330.]);
        for width in [900., 1000., 1280.] {
            let [left, right] = dock_widths(width, Some(720.), Some(800.));
            assert!(left >= 160. && right >= 220.);
            assert!(width - left - right - RAIL_WIDTH - SPLITTER * 2. >= 300.);
        }
        assert!(drawer_height(600., true, 500.) <= 235.);
        assert_eq!(drawer_height(1032., false, 200.), 0.);
    }
}
