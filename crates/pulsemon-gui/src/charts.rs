use egui::{Color32, Pos2, Rect, Rounding, Sense, Shape, Stroke, Ui, Vec2};

pub fn usage_color(pct: f32) -> Color32 {
    if pct >= 85.0 {
        Color32::from_rgb(235, 87, 87)
    } else if pct >= 60.0 {
        Color32::from_rgb(242, 185, 75)
    } else {
        Color32::from_rgb(64, 196, 148)
    }
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
}

/// Linearly blend two opaque RGB colors in sRGB space, completely avoiding
/// egui's gamma-premultiplied alpha blowout on Light Mode backgrounds.
fn blend_opaque(base: Color32, tint: Color32, alpha: f32) -> Color32 {
    Color32::from_rgb(
        lerp_u8(base.r(), tint.r(), alpha),
        lerp_u8(base.g(), tint.g(), alpha),
        lerp_u8(base.b(), tint.b(), alpha),
    )
}

/// Lightweight rounded horizontal progress bar with semantic fill.
pub fn draw_usage_bar(ui: &mut Ui, pct: f32, height: f32, accent: Option<Color32>) {
    let desired = Vec2::new(ui.available_width().max(40.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();

    let bg = if ui.visuals().dark_mode {
        Color32::from_rgb(44, 50, 60)
    } else {
        Color32::from_rgb(232, 236, 242)
    };
    let rounding = Rounding::same(height * 0.5);
    painter.rect_filled(rect, rounding, bg);

    let clamped = (pct / 100.0).clamp(0.0, 1.0);
    if clamped > 0.002 {
        let fill_rect =
            Rect::from_min_size(rect.min, Vec2::new(rect.width() * clamped, rect.height()));
        let color = accent.unwrap_or_else(|| usage_color(pct));
        painter.rect_filled(fill_rect, rounding, color);
    }
}

/// Zero-dependency anti-aliased real-time area chart rendered directly on egui::Painter.
pub fn draw_area_chart(
    ui: &mut Ui,
    samples: &[f32],
    max_y: f32,
    height: f32,
    stroke_color: Color32,
) {
    let desired = Vec2::new(ui.available_width().max(80.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    let dark = ui.visuals().dark_mode;
    let bg = if dark {
        Color32::from_rgb(22, 26, 32)
    } else {
        Color32::from_rgb(246, 248, 251)
    };
    let grid = if dark {
        Color32::from_rgb(38, 44, 54)
    } else {
        Color32::from_rgb(228, 232, 238)
    };
    let border = if dark {
        Color32::from_rgb(44, 50, 62)
    } else {
        Color32::from_rgb(220, 225, 233)
    };

    painter.rect_filled(rect, Rounding::same(6.0), bg);

    if samples.len() >= 2 {
        let eff_max = max_y.max(1.0);
        let count = samples.len();
        let dx = rect.width() / (count - 1) as f32;
        let mut points = Vec::with_capacity(count);

        for (i, &val) in samples.iter().enumerate() {
            let norm = (val / eff_max).clamp(0.0, 1.0);
            let x = rect.left() + dx * i as f32;
            let y = rect.bottom() - norm * (rect.height() - 4.0) - 2.0;
            points.push(Pos2::new(x, y));
        }

        // Opaque sRGB-blended fill (no gamma premultiplication white-out on Light Mode)
        let fill_color = blend_opaque(bg, stroke_color, if dark { 0.24 } else { 0.20 });

        for w in points.windows(2) {
            let poly = vec![
                w[0],
                w[1],
                Pos2::new(w[1].x, rect.bottom()),
                Pos2::new(w[0].x, rect.bottom()),
            ];
            painter.add(Shape::convex_polygon(poly, fill_color, Stroke::NONE));
        }

        // Draw subtle reference grid lines across the chart
        for frac in [0.25, 0.5, 0.75] {
            let y = rect.bottom() - rect.height() * frac;
            painter.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0_f32, grid),
            );
        }

        painter.add(Shape::line(points, Stroke::new(1.8_f32, stroke_color)));
    } else {
        for frac in [0.25, 0.5, 0.75] {
            let y = rect.bottom() - rect.height() * frac;
            painter.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0_f32, grid),
            );
        }
    }

    painter.rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, border));
}
