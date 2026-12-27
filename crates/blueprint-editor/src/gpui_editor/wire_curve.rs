//! View-only Blueprint wire geometry. Positions and tangents are in graph units.
type Position = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Curve(pub(super) [Position; 4]);

impl Curve {
    pub(super) fn between(from: Position, to: Position) -> Self {
        let dx = to[0] - from[0];
        let dy = (to[1] - from[1]).abs();
        // Adapt UE Blueprint's separate forward/backward, clamped horizontal
        // and vertical tangent contributions. These graph-unit limits are
        // tuned for our canvas; they are not asserted as UE4 config defaults.
        let tangent = if dx >= 0. {
            dx.min(500.) + dy.min(250.)
        } else {
            2. * (-dx).min(250.) + dy.min(250.)
        };
        // Cubic Hermite's endpoint derivatives are 3× the Bezier handles.
        // Both derivatives point right: leave an output on its right and
        // enter an input on its left, even on a backtracking connection.
        let handle = tangent / 3.;
        Self([from, [from[0] + handle, from[1]], [to[0] - handle, to[1]], to])
    }

    pub(super) fn map(self, transform: impl FnMut(Position) -> Position) -> Self {
        Self(self.0.map(transform))
    }

    pub(super) fn intersects(self, view: [f32; 4], margin: f32) -> bool {
        let [mut lo, mut hi] = [self.0[0]; 2];
        for [x, y] in self.0.into_iter().skip(1) {
            lo = [lo[0].min(x), lo[1].min(y)];
            hi = [hi[0].max(x), hi[1].max(y)];
        }
        hi[0] >= view[0] - margin
            && hi[1] >= view[1] - margin
            && lo[0] <= view[2] + margin
            && lo[1] <= view[3] + margin
    }

    fn halves(self) -> [Self; 2] {
        let [a, b, c, d] = self.0;
        let ab = midpoint(a, b);
        let bc = midpoint(b, c);
        let cd = midpoint(c, d);
        let left = midpoint(ab, bc);
        let right = midpoint(bc, cd);
        let center = midpoint(left, right);
        [Self([a, ab, left, center]), Self([center, right, cd, d])]
    }

    fn flatness_sq(self) -> f32 {
        let [a, b, c, d] = self.0;
        // Use distance to the finite chord. Distance to the infinite line
        // would erase a horizontal backtrack whose controls overshoot its ends.
        segment_distance_sq(b, a, d).max(segment_distance_sq(c, a, d))
    }

    pub(super) fn visit_lines(self, error: f32, mut line: impl FnMut(Position, Position)) {
        fn visit(curve: Curve, error_sq: f32, depth: u8, line: &mut impl FnMut(Position, Position)) {
            if depth == 12 || curve.flatness_sq() <= error_sq {
                line(curve.0[0], curve.0[3]);
            } else {
                for half in curve.halves() {
                    visit(half, error_sq, depth + 1, line);
                }
            }
        }
        visit(self, error * error, 0, &mut line);
    }

    pub(super) fn distance_sq(self, p: Position, radius: f32) -> f32 {
        if !self.intersects([p[0], p[1], p[0], p[1]], radius) {
            return f32::INFINITY;
        }
        let mut best = f32::INFINITY;
        // The callers express the hit radius in screen pixels converted once
        // to graph units; subdividing to 1/40th of it stays accurate at any zoom.
        self.visit_lines(radius / 40., |a, b| {
            best = best.min(segment_distance_sq(p, a, b));
        });
        best
    }
}

pub(super) fn segments(
    from: Position,
    waypoints: &[Position],
    to: Position,
) -> impl Iterator<Item = Curve> + '_ {
    waypoints.iter().copied().chain([to]).scan(from, |start, end| {
        let curve = Curve::between(*start, end);
        *start = end;
        Some(curve)
    })
}

fn midpoint([x, y]: Position, [u, v]: Position) -> Position {
    [0.5 * x + 0.5 * u, 0.5 * y + 0.5 * v]
}

fn segment_distance_sq(p: Position, a: Position, b: Position) -> f32 {
    let [dx, dy] = [b[0] - a[0], b[1] - a[1]];
    let [x, y] = [p[0] - a[0], p[1] - a[1]];
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > 0. {
        ((x * dx + y * dy) / len_sq).clamp(0., 1.)
    } else {
        0.
    };
    (x - dx * t).powi(2) + (y - dy * t).powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_backward_and_long_diagonals_leave_pins_horizontally() {
        let variants = [
            Curve::between([0., 0.], [360., 80.]),
            Curve::between([360., 0.], [0., 80.]),
            Curve::between([0., 0.], [2200., 1900.]),
            Curve::between([0., 0.], [22000., 19000.]),
            Curve::between([70., 10.], [70., 120.]),
        ];
        for Curve([from, a, b, to]) in variants {
            assert!(a[0] > from[0] && b[0] < to[0]);
            assert_eq!([from[1], to[1]], [a[1], b[1]]);
        }
        assert!(variants[1].0[1][0] - 360. > variants[0].0[1][0]);
        assert_eq!(variants[2].0[1], variants[3].0[1], "long ties are clamped");
        let Curve([p, a, b, q]) = Curve::between([17., -23.], [17.01, -22.99]);
        assert!(a[0] - p[0] < 0.02 && q[0] - b[0] < 0.02);
        let coincident = Curve::between(p, p);
        assert_eq!(coincident.0, [p; 4]);
        assert_eq!(coincident.distance_sq(p, 1.), 0.);
    }

    #[test]
    fn hit_geometry_follows_rendered_curve_at_any_zoom() {
        let world = Curve::between([900., -500.], [-800., 1200.]);
        let hit = world.halves()[0].halves()[0].0[3];
        let miss = [hit[0] + 310., hit[1]];
        for zoom in [0.18, 0.5, 1., 1.7, 2.5] {
            let view = |[x, y]: Position| [x * zoom + 147., y * zoom - 100.];
            let screen = world.map(view);
            let radius = 10. / zoom;
            assert!(world.distance_sq(hit, radius) < (0.25 / zoom).powi(2));
            assert!(screen.distance_sq(view(hit), 10.) < 0.25_f32.powi(2));
            assert!(screen.distance_sq(view(miss), 10.) > 100.);
            assert!(world.distance_sq(miss, radius) > radius.powi(2));
        }
    }

    #[test]
    fn preserves_manual_waypoints_and_clickable_backward_overhang() {
        let [start, first, second, end] = [[900., 100.], [400., 700.], [550., -30.], [0., 0.]];
        let pieces: Vec<_> = segments(start, &[first, second], end).collect();
        let anchors = [start, first, second, end];
        for (i, curve) in pieces.iter().enumerate() {
            assert_eq!([curve.0[0], curve.0[3]], [anchors[i], anchors[i + 1]]);
        }
        let back = Curve::between([80., 0.], [0., 0.]);
        let edge = back.halves()[0].halves()[0].halves()[0].0[3];
        assert!(edge[0] > 80.);
        assert!(back.intersects([edge[0], -2., edge[0] + 4., 2.], 0.));
        assert!(back.distance_sq(edge, 1.) < 0.01);
    }
}
