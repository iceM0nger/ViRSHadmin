//! Decorative VM fabric. The nodes do not report machine or network state.
use adw::prelude::*;
use gtk::cairo::{Context, Error, RadialGradient};
use std::{cell::Cell, f64::consts::TAU, rc::Rc};

pub(super) fn artwork() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .hexpand(true)
        .can_target(false)
        .build();
    let time = Rc::new(Cell::new(0.0));
    let phase = time.clone();
    area.set_draw_func(move |_, cr, w, h| {
        let _ = draw(cr, w as f64, h as f64, phase.get());
    });
    // A timer, not a tick callback: that one runs at every frame of the monitor
    // (280 a second on fast ones), also while nothing moves.
    let weak = area.downgrade();
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(40), move || {
        let Some(widget) = weak.upgrade() else {
            return gtk::glib::ControlFlow::Break;
        };
        let live = widget.settings().is_gtk_enable_animations()
            && widget
                .root()
                .and_then(|r| r.downcast::<gtk::Window>().ok())
                .is_some_and(|win| win.is_active());
        // the banner's background light stops too (:backdrop doesn't reach it)
        if let Some(banner) = widget.parent() {
            if live {
                banner.remove_css_class("still");
            } else {
                banner.add_css_class("still");
            }
        }
        if live && widget.is_mapped() && widget.width() >= 92 {
            time.set(time.get() + 0.04);
            widget.queue_draw();
        }
        gtk::glib::ControlFlow::Continue
    });
    area
}

type Color = (f64, f64, f64);
const ICE: Color = (0.25, 0.97, 1.);
const ROSE: Color = (1., 0.46, 0.92);

fn glow(c: &Context, x: f64, y: f64, r: f64, rgb: Color, power: f64) -> Result<(), Error> {
    let g = RadialGradient::new(x, y, 0., x, y, r);
    for (p, a) in [(0., 1.), (0.28, 0.42), (1., 0.)] {
        g.add_color_stop_rgba(p, rgb.0, rgb.1, rgb.2, a * power);
    }
    c.set_source(&g)?;
    c.rectangle(x - r, y - r, 2. * r, 2. * r);
    c.fill()
}

// Orthographic projection of a cube rotating about the vertical axis.
fn cube(c: &Context, x: f64, y: f64, size: f64, angle: f64, rgb: Color) -> Result<(), Error> {
    glow(c, x, y, size * 2.7, rgb, 0.76)?;
    let (sin, cos) = angle.sin_cos();
    let project = |i: usize, level: f64| {
        let a = if i == 0 || i == 3 { -1. } else { 1. };
        let b = if i < 2 { -1. } else { 1. };
        (
            x + size * (a * cos - b * sin),
            y + size * (0.42 * (a * sin + b * cos) + 0.87 * level),
        )
    };
    c.set_line_join(gtk::cairo::LineJoin::Round);
    c.set_line_width(if size > 10. { 1.3 } else { 0.85 });
    for i in 0..4 {
        let j = (i + 1) % 4;
        let (ax, ay) = project(i, 0.);
        let (bx, by) = project(j, 0.);
        if ay + by < 2. * y {
            continue;
        }
        for (k, l) in [(i, -1.), (j, -1.), (j, 1.), (i, 1.)] {
            let (px, py) = project(k, l);
            c.line_to(px, py);
        }
        c.close_path();
        let v = if ax + bx < 2. * x { 0.3 } else { 0.12 };
        c.set_source_rgba(0.06 + rgb.0 * v, 0.04 + rgb.1 * v, 0.35 + v, 0.91);
        c.fill_preserve()?;
        c.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.96);
        c.stroke()?;
        // Three etched server slots on the visible faces.
        for n in 0..3 {
            let d = (n as f64 - 1.) * size * 0.41;
            c.move_to(ax * 0.8 + bx * 0.2, ay * 0.8 + by * 0.2 + d);
            c.line_to(ax * 0.2 + bx * 0.8, ay * 0.2 + by * 0.8 + d);
        }
        c.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.65);
        c.stroke()?;
    }
    for i in 0..4 {
        let (px, py) = project(i, -1.);
        c.line_to(px, py);
    }
    c.close_path();
    c.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.76);
    c.fill_preserve()?;
    c.set_source_rgba(1., 1., 1., 0.94);
    c.stroke()
}

fn draw(c: &Context, w: f64, h: f64, t: f64) -> Result<(), Error> {
    if w < 92. || h < 32. {
        return Ok(());
    }
    c.save()?;
    c.translate(w / 2., h / 2.);
    let r = (h * 0.225).min(w / 9.);
    let bob = (t * 1.65).sin() * r * 0.14;
    for side in [-1., 1.] {
        let color = if side < 0. { ICE } else { ROSE };
        for n in 0..3 {
            let k = n as f64;
            let x = side * w * (0.22 + 0.107 * k);
            let y = h * ((t * 0.82 + k * 2.1 + side).sin() * 0.085 + (k - 1.) * 0.23);
            if x.abs() < r * 2.2 {
                continue;
            }
            for strand in 0..4 {
                let arc = h * (0.24 * (t + side + k).sin() + 0.055 * strand as f64);
                c.move_to(0., bob);
                c.curve_to(x * 0.4, arc, x * 0.6, y - arc, x, y);
                c.set_line_width(if strand == 0 { 1.35 } else { 0.75 });
                c.set_source_rgba(
                    color.0,
                    color.1,
                    color.2,
                    if strand == 0 { 0.83 } else { 0.35 },
                );
                c.stroke()?;
                if strand == 0 {
                    let u = (t * 0.42 + 0.31 * k + 0.15 * side).rem_euclid(1.);
                    let v = 1. - u;
                    let px = x * (1.2 * v * v * u + 1.8 * v * u * u + u * u * u);
                    let py = bob * v * v * v
                        + 3. * v * v * u * arc
                        + 3. * v * u * u * (y - arc)
                        + u * u * u * y;
                    glow(c, px, py, 11., color, 0.95)?;
                    c.arc(px, py, 1.8, 0., TAU);
                    c.set_source_rgb(1., 1., 1.);
                    c.fill()?;
                }
            }
            cube(c, x, y, r * (0.40 - 0.058 * k), side * t * 0.65 + k, color)?;
        }
    }
    for n in 0..2 {
        c.save()?;
        c.translate(0., r * 1.56);
        c.scale(1., 0.19);
        let a = t * (if n == 0 { 1.3 } else { -1. }) + n as f64;
        for i in 0..3 {
            let p = a + i as f64 * TAU / 3.;
            c.arc(0., 0., r * (1.6 + n as f64 * 0.6), p, p + 1.65);
            c.set_line_width(2.4);
            c.set_source_rgba(0.69, 0.94, 1., 0.82);
            c.stroke()?;
        }
        c.restore()?;
    }
    cube(c, 0., bob - r * 0.2, r, t * 0.55 + 0.7, ICE)?;
    c.restore()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moves_and_collapses() {
        let frame = |w, t| {
            let mut s =
                gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, w, 82).unwrap();
            draw(&Context::new(&s).unwrap(), w as f64, 82., t).unwrap();
            s.data().unwrap().to_vec()
        };
        assert_eq!(frame(80, 0.), frame(80, 1.));
        assert_ne!(frame(680, 0.), frame(680, 1.));
    }
}
