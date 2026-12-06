//! Vector shapes of the [`Icon`]s.
//!
//! Vector masks are scaled to the icon rectangle and filled even-odd. The currency silhouettes
//! provide a deterministic fallback when the optional currency art is unavailable.

use crate::draw::Icon;

/// One path segment, in view-box units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub view_width: f32,
    pub view_height: f32,
    pub segs: Vec<Seg>,
}

/// Width over height of the icon's natural shape. Layout sizes an icon's rectangle with it so the
/// shape is not distorted; [`Icon::Cartouche`] stretches and reports 1.
pub fn aspect(icon: &Icon) -> f32 {
    let s = shape(icon);
    s.view_width / s.view_height
}

/// The outline of `icon`. `Icon::Part` has no bundled art in this build and draws the lozenge.
pub fn shape(icon: &Icon) -> Shape {
    match icon {
        Icon::Platinum => platinum(),
        Icon::Ducat => ducat(),
        Icon::Blueprint => blueprint(),
        Icon::Lozenge | Icon::Part(_) => lozenge(),
        Icon::Cartouche => cartouche(),
    }
}

fn polygon(points: &[(f32, f32)], segs: &mut Vec<Seg>) {
    for (i, &(x, y)) in points.iter().enumerate() {
        segs.push(if i == 0 {
            Seg::Move(x, y)
        } else {
            Seg::Line(x, y)
        });
    }
    segs.push(Seg::Close);
}

/// An ellipse as four cubic curves.
fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32, segs: &mut Vec<Seg>) {
    const K: f32 = 0.552_284_8;
    segs.push(Seg::Move(cx + rx, cy));
    segs.push(Seg::Cubic(
        cx + rx,
        cy + ry * K,
        cx + rx * K,
        cy + ry,
        cx,
        cy + ry,
    ));
    segs.push(Seg::Cubic(
        cx - rx * K,
        cy + ry,
        cx - rx,
        cy + ry * K,
        cx - rx,
        cy,
    ));
    segs.push(Seg::Cubic(
        cx - rx,
        cy - ry * K,
        cx - rx * K,
        cy - ry,
        cx,
        cy - ry,
    ));
    segs.push(Seg::Cubic(
        cx + rx * K,
        cy - ry,
        cx + rx,
        cy - ry * K,
        cx + rx,
        cy,
    ));
    segs.push(Seg::Close);
}

/// A canister seen from its lit end: a body with a rounded face, and the glowing opening cut out.
fn platinum() -> Shape {
    let mut segs = vec![
        Seg::Move(4.5, 4.0),
        Seg::Line(17.5, 1.5),
        Seg::Cubic(21.5, 1.5, 24.0, 6.0, 24.0, 12.0),
        Seg::Cubic(24.0, 18.0, 21.5, 22.5, 17.5, 22.5),
        Seg::Line(4.5, 20.0),
        Seg::Cubic(2.5, 19.6, 1.0, 18.4, 1.0, 16.5),
        Seg::Line(1.0, 7.5),
        Seg::Cubic(1.0, 5.6, 2.5, 4.4, 4.5, 4.0),
        Seg::Close,
    ];
    ellipse(17.3, 12.0, 3.6, 7.0, &mut segs);
    Shape {
        view_width: 24.5,
        view_height: 24.0,
        segs,
    }
}

/// The ducat sigil: a crest with three vertical slits.
fn ducat() -> Shape {
    let mut segs = vec![
        Seg::Move(9.0, 0.5),
        Seg::Line(16.0, 4.0),
        Seg::Cubic(17.6, 6.0, 17.6, 9.5, 16.0, 13.5),
        Seg::Line(13.0, 22.0),
        Seg::Line(9.0, 23.5),
        Seg::Line(5.0, 22.0),
        Seg::Line(2.0, 13.5),
        Seg::Cubic(0.4, 9.5, 0.4, 6.0, 2.0, 4.0),
        Seg::Close,
    ];
    polygon(
        &[(8.0, 5.0), (10.0, 5.0), (10.0, 19.0), (8.0, 19.0)],
        &mut segs,
    );
    polygon(
        &[(4.2, 6.0), (5.8, 6.0), (5.8, 14.0), (4.2, 14.0)],
        &mut segs,
    );
    polygon(
        &[(12.2, 6.0), (13.8, 6.0), (13.8, 14.0), (12.2, 14.0)],
        &mut segs,
    );
    Shape {
        view_width: 18.0,
        view_height: 24.0,
        segs,
    }
}

/// A dog-eared sheet with a set-square cut out.
fn blueprint() -> Shape {
    let mut segs = Vec::new();
    polygon(
        &[
            (4.0, 1.0),
            (15.0, 1.0),
            (20.0, 6.0),
            (20.0, 23.0),
            (4.0, 23.0),
        ],
        &mut segs,
    );
    polygon(&[(15.0, 1.0), (15.0, 6.0), (20.0, 6.0)], &mut segs);
    polygon(&[(7.0, 19.0), (7.0, 10.0), (15.0, 19.0)], &mut segs);
    Shape {
        view_width: 24.0,
        view_height: 24.0,
        segs,
    }
}

/// A plain lozenge.
fn lozenge() -> Shape {
    let mut segs = Vec::new();
    polygon(
        &[(12.0, 2.0), (22.0, 12.0), (12.0, 22.0), (2.0, 12.0)],
        &mut segs,
    );
    Shape {
        view_width: 24.0,
        view_height: 24.0,
        segs,
    }
}

fn cartouche() -> Shape {
    let mut segs = Vec::new();
    polygon(
        &[(0.0, 0.0), (1.0, 0.0), (1.0, 0.68), (0.5, 1.0), (0.0, 0.68)],
        &mut segs,
    );
    Shape {
        view_width: 1.0,
        view_height: 1.0,
        segs,
    }
}
