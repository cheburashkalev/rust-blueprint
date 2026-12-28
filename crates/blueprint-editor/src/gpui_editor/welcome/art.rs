//! Scalable paths for the isometric mark on page 05 of UI-UX.figcraft.
use gpui::{IntoElement, PathBuilder, Styled, canvas, point, px, rgb};

type Point = (f32, f32);
struct Drawing<'a> {
    window: &'a mut gpui::Window,
    origin: gpui::Point<gpui::Pixels>,
    scale: f32,
}

impl Drawing<'_> {
    fn path(&mut self, points: &[Point], color: u32, stroke: f32) {
        let mut path = if stroke == 0. {
            PathBuilder::fill()
        } else {
            PathBuilder::stroke(px(stroke * self.scale))
        };
        let at = |(x, y): Point| self.origin + point(px(x * self.scale), px(y * self.scale));
        path.move_to(at(points[0]));
        for &p in &points[1..] {
            path.line_to(at(p));
        }
        if stroke == 0. {
            path.close();
        }
        if let Ok(path) = path.build() {
            self.window.paint_path(path, rgb(color));
        }
    }

    fn face(&mut self, corners: [Point; 4], fill: u32, edge: u32, width: f32) {
        self.path(&corners, fill, 0.);
        let [a, b, c, d] = corners;
        self.path(&[a, b, c, d, a], edge, width);
    }

    fn tile(&mut self, (x, y): Point, r: f32, h: f32, [top, left, right, edge]: [u32; 4]) {
        let front = y + r / 2.;
        self.face(
            [(x - r, y), (x, front), (x, front + h), (x - r, y + h)],
            left,
            edge,
            1.,
        );
        self.face(
            [(x, front), (x + r, y), (x + r, y + h), (x, front + h)],
            right,
            edge,
            1.,
        );
        self.face(
            [(x - r, y), (x, y - r / 2.), (x + r, y), (x, front)],
            top,
            edge,
            1.6,
        );
    }

    fn wire(&mut self, coords: &[Point], color: u32) {
        self.path(coords, 0x232f42, 7.);
        self.path(coords, color, 2.);
        let (x, y) = coords[0];
        self.face(
            [(x - 7., y), (x, y - 3.5), (x + 7., y), (x, y + 3.5)],
            super::BG,
            color,
            1.8,
        );
    }

    fn draw(&mut self) {
        let tones = [0x354964, 0x30415a, 0x2c394d, 0x273242, 0x222a37, 0x1e232b];
        for i in -12..=12 {
            for j in -12..=12 {
                let x = ((i - j) * 34) as f32;
                let y = ((i + j) * 17 + 14) as f32;
                for dx in [-34., 34.] {
                    let radius = ((x + dx / 2.) / 390.).hypot((y + 8.) / 130.);
                    if let Some(&tone) = tones.get((radius * 6.) as usize) {
                        self.path(&[(x, y), (x + dx, y + 17.)], tone, 1.);
                    }
                }
            }
        }
        for (x, y) in [
            (-272., 14.),
            (-204., -54.),
            (-102., 99.),
            (204., -54.),
            (170., 65.),
            (272., 14.),
            (136., -54.),
            (-170., 31.),
            (-68., -88.),
            (68., 82.),
            (-340., 14.),
            (306., -3.),
        ] {
            self.path(&[(x - 3.5, y), (x + 3.5, y)], 0x517298, 1.3);
            self.path(&[(x, y - 3.5), (x, y + 3.5)], 0x517298, 1.3);
        }
        self.wire(
            &[(-308., -5.), (-252., 23.), (-181., -12.), (-72., 42.)],
            0x699dff,
        );
        self.wire(&[(-218., 65.), (-124., 18.), (-62., 49.)], 0x70dece);
        self.wire(
            &[(-146., -59.), (-106., -39.), (-74., -55.), (-14., -25.)],
            0x547cac,
        );
        self.wire(
            &[
                (294., 7.),
                (244., -18.),
                (170., 19.),
                (134., 1.),
                (83., 27.),
            ],
            0x8faeff,
        );
        self.wire(
            &[(198., 59.), (158., 39.), (117., 60.), (84., 43.)],
            0x6587dd,
        );
        self.wire(
            &[(235., -54.), (200., -36.), (173., -49.), (95., -10.)],
            0x6ae2d1,
        );
        for pos in [(-252., 19.), (170., 15.)] {
            self.tile(pos, 13., 5., [0x557fbe, 0x304d70, 0x263952, 0x79aeff]);
        }
        for pos in [(200., -40.), (-124., 14.)] {
            self.tile(pos, 13., 5., [0x418f84, 0x305858, 0x283f42, 0x64ccbe]);
        }
        self.tile(
            (0., 39.),
            111.,
            9.,
            [0x20324e, 0x203962, 0x182947, 0x5688d9],
        );
        for x in (-79..84).step_by(18) {
            let x = x as f32;
            let dy = (111. - x.abs()) / 2.;
            self.path(&[(x, 39. - dy), (x, 39. + dy)], 0x375584, 0.8);
        }
        self.tile((0., 8.), 102., 8., [0x234e61, 0x175058, 0x193848, 0x65d9cb]);
        for x in [29., 41., 53., 65.] {
            self.path(&[(x, 63. - x / 2.), (x + 5., 60.5 - x / 2.)], 0xa1ffee, 2.);
        }
        self.tile(
            (0., -32.),
            104.,
            12.,
            [0x3267bf, 0x345db3, 0x223e85, 0x89b9ff],
        );
        self.face(
            [(-90., -32.), (0., -77.), (90., -32.), (0., 13.)],
            0x376fce,
            0x73a5f6,
            1.1,
        );
        let project = |(u, v): Point| (u - v, (u + v) / 2. - 32.);
        for (x, y) in [(-20., -16.), (20., 16.)] {
            self.face(
                [(-11., -9.), (11., -9.), (11., 9.), (-11., 9.)]
                    .map(|(u, v)| project((x + u, y + v))),
                0x295299,
                0xe5f3ff,
                3.3,
            );
        }
        for route in [
            [(-9., -16.), (10., -16.), (20., -6.), (20., 7.)],
            [(-20., -7.), (-20., 6.), (-10., 16.), (9., 16.)],
        ] {
            self.path(&route.map(project), 0xe5f3ff, 3.3);
        }
    }
}

pub(super) fn mark(scale: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            Drawing {
                window,
                origin: bounds.center(),
                scale,
            }
            .draw();
        },
    )
    .w(px(780. * scale))
    .h(px(270. * scale))
    .flex_shrink_0()
}
