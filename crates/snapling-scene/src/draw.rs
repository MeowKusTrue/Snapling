use super::*;

/// Decorations over the already blitted frame. `lay` must come from [`layout`] of `sc`.
pub fn draw(pm: &mut PixmapMut<'_>, sc: &Scene<'_>, lay: &Layout) {
    let s = sc.scale;
    let f = fonts();
    let id = Transform::identity();
    if let Some(t) = &sc.tools {
        if let Some(el) = t.live {
            draw_element(pm, el);
        }
        if let Some((at, typed)) = t.caret {
            let look = t.style.looks[Tool::Text as usize];
            let words = format!("{typed}|");
            let el = annotate::Element {
                clear: look.clear,
                kind: annotate::Kind::Text(at, words, t.style.font, None, t.style.text),
                color: look.color,
                size: look.size,
            };
            draw_element(pm, &el);
        }
    }
    if let Some(el) = sc.tools.as_ref().and_then(|t| t.mark) {
        mark_frame(pm, el, s);
    }
    if let Some(hv) = &sc.hover
        && sc.selection.is_none()
    {
        let rad = if hv.target == Target::Element {
            6.0
        } else {
            12.0
        } * s;
        let mon = sc.monitor;
        if let Some(p) = rr(
            fit(inflate(hv.rect, (4.0 * s) as i32), mon, 2.0 * s),
            rad + 4.0 * s,
        ) {
            pm.stroke_path(
                &p,
                &paint([0xFF, 0x8A, 0x1F, 46]),
                &stroke(4.0 * s),
                id,
                None,
            );
        }
        if let Some(p) = rr(fit(inflate(hv.rect, (1.0 * s) as i32), mon, s), rad + s) {
            pm.stroke_path(&p, &paint(ORANGE), &stroke(2.0 * s), id, None);
        }
    }
    let lasso = sc.tools.as_ref().and_then(|t| t.lasso);
    if let Some(p) = lasso.and_then(annotate::polygon) {
        let c = [255, 255, 255, 178];
        pm.stroke_path(&p, &paint(c), &stroke(1.5 * s), id, None);
    }
    if let Some(sel) = sc.selection.filter(|_| lasso.is_none()) {
        // Design «А»: a hairline, with corners that show where to pull.
        let a = fit(sel, sc.monitor, 1.0 * s);
        if let Some(p) = rr(a, 3.0 * s) {
            pm.stroke_path(&p, &paint([255, 255, 255, 128]), &stroke(s), id, None);
        }
        let (x0, y0) = (a.left as f32, a.top as f32);
        let (x1, y1) = (a.right() as f32, a.bottom() as f32);
        let len = (14.0 * s)
            .min(a.width as f32 / 2.0)
            .min(a.height as f32 / 2.0);
        let rad = (4.0 * s).min(len);
        for (cx, cy, dx, dy) in [
            (x0, y0, 1.0, 1.0),
            (x1, y0, -1.0, 1.0),
            (x0, y1, 1.0, -1.0),
            (x1, y1, -1.0, -1.0),
        ] {
            let mut pb = PathBuilder::new();
            pb.move_to(cx, cy + dy * len);
            pb.line_to(cx, cy + dy * rad);
            pb.quad_to(cx, cy, cx + dx * rad, cy);
            pb.line_to(cx + dx * len, cy);
            if let Some(p) = pb.finish() {
                pm.stroke_path(&p, &paint([255, 255, 255, 255]), &stroke(2.0 * s), id, None);
            }
        }
        // Side handles, where a side is long enough to keep them clear of the corners.
        if sc.confirmed {
            let (mx, my) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            let half = 7.0 * s;
            for (cx, cy, dx, dy, side) in [
                (mx, y0, half, 0.0, a.width),
                (mx, y1, half, 0.0, a.width),
                (x0, my, 0.0, half, a.height),
                (x1, my, 0.0, half, a.height),
            ] {
                let mut pb = PathBuilder::new();
                pb.move_to(cx - dx, cy - dy);
                pb.line_to(cx + dx, cy + dy);
                if let Some(p) = pb.finish().filter(|_| side as f32 >= 48.0 * s) {
                    pm.stroke_path(&p, &paint([255, 255, 255, 255]), &stroke(2.0 * s), id, None);
                }
            }
        }
    }
    if let Some((pill, label)) = &lay.size_pill {
        glass(pm, *pill, 7.0 * s, GLASS_HINT, 20.0 * s, false);
        let cy = pill.top as f32 + pill.height as f32 / 2.0;
        text(
            pm,
            &f.mono,
            label,
            pill.left as f32 + 8.0 * s,
            cy,
            11.0 * s,
            [0xC9, 0xD2, 0xE3, 255],
        );
    }
    if let (Some(pill), Some(hv)) = (lay.hover_pill, &sc.hover) {
        glass(pm, pill, pill.height as f32 / 2.0, GLASS, 20.0 * s, false);
        let cy = pill.top as f32 + pill.height as f32 / 2.0;
        let tag_w = text_w(&f.semibold, hv.target.label(), 13.0 * s) + 18.0 * s;
        let tag = r(pill.left as f32 + 6.0 * s, cy - 12.0 * s, tag_w, 24.0 * s);
        if let Some(p) = rr(tag, 12.0 * s) {
            pm.fill_path(
                &p,
                &paint([0xFF, 0x8A, 0x1F, 41]),
                FillRule::Winding,
                id,
                None,
            );
        }
        text(
            pm,
            &f.semibold,
            hv.target.label(),
            tag.left as f32 + 9.0 * s,
            cy,
            13.0 * s,
            [0xFF, 0xB7, 0x74, 255],
        );
        text(
            pm,
            &f.regular,
            &hover_text(hv),
            tag.right() as f32 + 8.0 * s,
            cy,
            13.0 * s,
            [0xC9, 0xD2, 0xE3, 255],
        );
    }
    for (panel, rad) in [(lay.toolbar, 14.0), (lay.strip, 16.0), (lay.options, 14.0)] {
        let Some(bar) = panel else { continue };
        glass(pm, bar, rad * s, GLASS, 24.0 * s, true);
        // Top highlight of the mockup's inset shadow.
        let mut pb = PathBuilder::new();
        pb.move_to(bar.left as f32 + 16.0 * s, bar.top as f32 + 1.0);
        pb.line_to(bar.right() as f32 - 16.0 * s, bar.top as f32 + 1.0);
        if let Some(top) = pb.finish() {
            pm.stroke_path(&top, &paint([255, 255, 255, 20]), &stroke(1.0), id, None);
        }
    }
    if let Some(g) = lay.grip {
        let (cx, cy) = (
            g.left as f32 + g.width as f32 / 2.0,
            g.bottom() as f32 - 7.0 * s,
        );
        for i in -1..=1 {
            let dot = r(cx + i as f32 * 5.0 * s - s, cy - s, 2.0 * s, 2.0 * s);
            if let Some(p) = rr(dot, s) {
                pm.fill_path(
                    &p,
                    &paint([255, 255, 255, 110]),
                    FillRule::Winding,
                    id,
                    None,
                );
            }
        }
    }
    for d in &lay.dividers {
        if let Some(p) = rr(*d, 0.0) {
            pm.fill_path(&p, &paint([255, 255, 255, 31]), FillRule::Winding, id, None);
        }
    }
    let tools = sc.tools.as_ref();
    for &(b_rect, c) in &lay.buttons {
        if c.is_live() {
            continue;
        }
        let hovered = sc.hover_button == Some(c);
        let (bx, by, bw, bh) = (
            b_rect.left as f32,
            b_rect.top as f32,
            b_rect.width as f32,
            b_rect.height as f32,
        );
        let (cx, cy) = (bx + bw / 2.0, by + bh / 2.0);
        let selected = tools.is_some_and(|t| match c {
            Control::Tool(x) => t.tool == Some(x),
            Control::Select => t.tool.is_none() && !t.lasso_mode,
            Control::Lasso => t.tool.is_none() && t.lasso_mode,
            Control::Picker => t.picker,
            Control::ColorFormat(i) => t.color_format.index() == i,
            Control::Action(Button::Blur) => t.tool == Some(Tool::Blur),
            Control::Action(Button::Place) => t.translate,
            Control::Action(Button::Qr) => t.qr,
            Control::Action(Button::Color) => t.picker,
            Control::Color(i) => t.look().color == COLORS[i],
            Control::Own => !COLORS.contains(&t.look().color),
            Control::Size(i) => t.look().size == SIZES[i],
            Control::Gauss(g) => t.blur.gauss == g,
            Control::Strength(i) => t.blur.strength == i,
            Control::Head(i) => t.style.arrow.head == Head::ENDS[i],
            Control::Tail(i) => t.style.arrow.tail == Head::STARTS[i],
            Control::Dash(i) => t.style.arrow.dash == Dash::EVERY[i],
            Control::Route(i) => match Route::EVERY.get(i) {
                Some(r) => !t.style.free && t.style.arrow.route == *r,
                None => t.style.free,
            },
            Control::StepStyle(i) => t.style.step == StepStyle::EVERY[i],
            Control::Count(i) => t.style.count == Count::EVERY[i],
            Control::TextStyle(i) => t.style.text.style == TextStyle::EVERY[i],
            Control::Bold => t.style.text.bold,
            Control::Italic => t.style.text.italic,
            Control::Align(i) => t.style.text.align == Align::EVERY[i],
            Control::FontAt(i) => font_at(i) == Some(t.style.font),
            _ => false,
        });
        let disabled = tools.is_some_and(|t| {
            (c == Control::Undo && !t.can_undo) || (c == Control::Redo && !t.can_redo)
        });
        if c == Control::Action(Button::Copy) {
            let fill = if hovered {
                [0x37, 0x67, 0xEE, 255]
            } else {
                BLUE
            };
            if let Some(p) = rr(b_rect, 10.0 * s) {
                pm.fill_path(&p, &paint(fill), FillRule::Winding, id, None);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(bx + 10.0 * s, by + 1.0);
            pb.line_to(bx + bw - 10.0 * s, by + 1.0);
            if let Some(top) = pb.finish() {
                pm.stroke_path(&top, &paint([255, 255, 255, 46]), &stroke(1.0), id, None);
            }
            icon(
                pm,
                icon_data(Button::Copy),
                bx + 18.5 * s,
                cy,
                17.0 * s,
                [255; 4],
            );
            text(
                pm,
                &f.semibold,
                t("Копировать"),
                bx + 35.0 * s,
                cy,
                13.5 * s,
                [255; 4],
            );
            continue;
        }
        let filled = matches!(
            c,
            Control::Tool(_)
                | Control::Gauss(_)
                | Control::Select
                | Control::Lasso
                | Control::Picker
                | Control::ColorFormat(_)
                | Control::Action(Button::Blur)
                | Control::Action(Button::Place)
                | Control::Action(Button::Qr)
                | Control::Action(Button::Color)
                | Control::Head(_)
                | Control::Tail(_)
                | Control::Dash(_)
                | Control::Route(_)
                | Control::StepStyle(_)
                | Control::Count(_)
                | Control::TextStyle(_)
                | Control::Bold
                | Control::Italic
                | Control::Align(_)
                | Control::FontAt(_)
        );
        let fill = if selected && filled {
            Some(BLUE)
        } else if hovered && !disabled && !matches!(c, Control::Slide(_) | Control::Own) {
            Some([255, 255, 255, 20])
        } else {
            None
        };
        if let Some(fill) = fill
            && let Some(p) = rr(b_rect, 11.0 * s)
        {
            pm.fill_path(&p, &paint(fill), FillRule::Winding, id, None);
        }
        let on = if selected { [255; 4] } else { ICON_MUTED };
        match c {
            Control::Action(b) => {
                let (size, col) = if b == Button::Cancel {
                    (17.0, ICON_MUTED)
                } else {
                    (18.0, ICON)
                };
                icon(pm, icon_data(b), cx, cy, size * s, col);
            }
            Control::Tool(t) => {
                let col = if selected { [255; 4] } else { ICON };
                icon(pm, tool_icon(t), cx, cy, 19.0 * s, col);
            }
            Control::Picker => {
                let col = if selected { [255; 4] } else { ICON };
                icon(pm, &PIPETTE, cx, cy, 19.0 * s, col);
            }
            Control::ColorFormat(i) => {
                let label = ColorFormat::ALL[i].label();
                let col = if selected { [255; 4] } else { ICON };
                let w = text_w(&f.semibold, label, 13.0 * s);
                text(pm, &f.semibold, label, cx - w / 2.0, cy, 13.0 * s, col);
            }
            Control::Select | Control::Lasso => {
                let col = if selected { [255; 4] } else { ICON };
                let d: &[&str] = if c == Control::Select {
                    &SELECT
                } else {
                    &LASSO
                };
                icon(pm, d, cx, cy, 19.0 * s, col);
            }
            Control::Undo | Control::Redo => {
                let col = if disabled {
                    [0xE6, 0xEB, 0xF5, 70]
                } else {
                    ICON
                };
                let d: &[&str] = if c == Control::Undo { &UNDO } else { &REDO };
                icon(pm, d, cx, cy, 19.0 * s, col);
            }
            Control::Color(i) => {
                let [r0, g0, b0] = COLORS[i];
                if let Some(p) = PathBuilder::from_circle(cx, cy, 9.0 * s) {
                    pm.fill_path(&p, &paint([r0, g0, b0, 255]), FillRule::Winding, id, None);
                    pm.stroke_path(&p, &paint([255, 255, 255, 40]), &stroke(1.0), id, None);
                }
                if (selected || hovered)
                    && let Some(p) = PathBuilder::from_circle(cx, cy, 11.5 * s)
                {
                    let a = if selected { 255 } else { 110 };
                    pm.stroke_path(&p, &paint([255, 255, 255, a]), &stroke(1.5 * s), id, None);
                }
            }
            Control::Size(i) => {
                if let Some(p) = PathBuilder::from_circle(cx, cy, (2.5 + i as f32 * 2.0) * s) {
                    pm.fill_path(&p, &paint(on), FillRule::Winding, id, None);
                }
            }
            Control::Strength(i) => {
                for k in 0..=i {
                    let h = (6.0 + 4.0 * f32::from(k)) * s;
                    let x = cx - f32::from(i) * 3.0 * s + f32::from(k) * 6.0 * s;
                    if let Some(p) = rrect(x - 1.5 * s, cy + 7.0 * s - h, 3.0 * s, h, 1.5 * s) {
                        pm.fill_path(&p, &paint(on), FillRule::Winding, id, None);
                    }
                }
            }
            Control::Gauss(g) => {
                let col = if selected { [255; 4] } else { ICON };
                let d: &[&str] = if g { &DROP } else { &CUBES };
                icon(pm, d, cx, cy, 19.0 * s, col);
            }
            Control::Own => {
                let mine = tools.map(|t| t.look().color).filter(|_| selected);
                for k in 0..24 {
                    let edge = |k: i32| {
                        let (sin, cos) = (k as f32 / 24.0 * std::f32::consts::TAU).sin_cos();
                        Pt {
                            x: cx + 9.0 * s * cos,
                            y: cy + 9.0 * s * sin,
                        }
                    };
                    let [r0, g0, b0] = mine.unwrap_or(own_color(k as f32 / 24.0, 0.55));
                    if let Some(p) = annotate::polygon(&[Pt { x: cx, y: cy }, edge(k), edge(k + 1)])
                    {
                        let mut paint = paint([r0, g0, b0, 255]);
                        // Soft edges would show the seams between the wedges.
                        paint.anti_alias = false;
                        pm.fill_path(&p, &paint, FillRule::Winding, id, None);
                    }
                }
                if let Some(p) = PathBuilder::from_circle(cx, cy, 11.5 * s) {
                    let a = match (selected, hovered) {
                        (true, _) => 255,
                        (_, true) => 110,
                        _ => 0,
                    };
                    pm.stroke_path(&p, &paint([255, 255, 255, a]), &stroke(1.5 * s), id, None);
                }
            }
            Control::Slide(which) => {
                if let Some(t) = tools {
                    slider(pm, b_rect, which, t, s);
                }
            }
            Control::Head(_) | Control::Tail(_) | Control::Dash(_) | Control::Route(_) => {
                let mut style = ArrowStyle {
                    head: Head::None,
                    ..ArrowStyle::NEW
                };
                let mut lift = 9.0 * s;
                match c {
                    Control::Head(i) => style.head = Head::ENDS[i],
                    Control::Tail(i) => style.tail = Head::STARTS[i],
                    Control::Dash(i) => {
                        style.dash = Dash::EVERY[i];
                        lift = 0.0;
                    }
                    Control::Route(i) => match Route::EVERY.get(i) {
                        Some(r) => style.route = *r,
                        None => {
                            icon(pm, &SHAPE_HAND, cx, cy, 24.0 * s, [255; 4]);
                            continue;
                        }
                    },
                    _ => {}
                }
                let at = |k: f32| Pt {
                    x: cx + 16.0 * s * k,
                    y: cy - lift * k,
                };
                let el = annotate::Element {
                    clear: 0,
                    kind: annotate::Kind::Arrow(at(-1.0), at(1.0), style),
                    color: [255; 3],
                    size: 3.0 * s,
                };
                draw_element(pm, &el);
            }
            Control::StepStyle(i) => {
                let style = StepStyle::EVERY[i];
                // Radius 8 at scale 1; what hangs below makes it sit higher.
                let lift = match style {
                    StepStyle::Pin | StepStyle::Bubble => 3.0 * s,
                    _ => 0.0,
                };
                let at = Pt {
                    x: cx,
                    y: cy - lift,
                };
                let (color, count) = tools.map_or((COLORS[0], Count::Digits), |t| {
                    (t.look().color, t.style.count)
                });
                let el = annotate::Element {
                    clear: 0,
                    kind: annotate::Kind::Step(at, 1, style, count, None),
                    color,
                    size: (8.0 * s - 10.0) / 2.5,
                };
                draw_element(pm, &el);
            }
            Control::Count(i) => {
                let label = ["1 2 3", "A B C", "I II III"][i];
                let col = if selected { [255; 4] } else { ICON };
                let w = text_w(&f.semibold, label, 13.0 * s);
                text(pm, &f.semibold, label, cx - w / 2.0, cy, 13.0 * s, col);
            }
            Control::Number(more) => {
                let d: &[&str] = if more { &PLUS } else { &MINUS };
                icon(pm, d, cx, cy, 17.0 * s, ICON);
                if more && let (Some(panel), Some(t)) = (lay.options, tools) {
                    let label = t.style.count.show(t.number);
                    let w = text_w(&f.semibold, &label, 15.0 * s);
                    let mid = panel.left as f32 + panel.width as f32 / 2.0;
                    text(pm, &f.semibold, &label, mid - w / 2.0, cy, 15.0 * s, TEXT);
                }
            }
            Control::TextStyle(i) => {
                let look = TextLook {
                    style: TextStyle::EVERY[i],
                    ..TextLook::default()
                };
                let color = tools.map_or(COLORS[0], |t| t.look().color);
                sample(pm, "Aa", look, color, (cx, cy), 15.0 * s);
            }
            Control::Bold | Control::Italic => {
                let look = TextLook {
                    style: TextStyle::Plain,
                    bold: c == Control::Bold,
                    italic: c == Control::Italic,
                    align: Align::Left,
                };
                let label = if look.bold { "B" } else { "I" };
                sample(pm, label, look, [255; 3], (cx, cy), 17.0 * s);
            }
            Control::Align(i) => icon(pm, &ALIGNS[i], cx, cy, 18.0 * s, ICON),
            Control::Fonts | Control::FontAt(_) => {
                let open = tools.is_some_and(|t| t.fonts.is_some());
                let family = match c {
                    Control::FontAt(i) => font_at(i),
                    _ => tools.map(|t| t.style.font),
                };
                let fs = 13.0 * s;
                let room = if c == Control::Fonts { 40.0 } else { 18.0 };
                let name = clip_text(
                    &f.semibold,
                    font_name(family.unwrap_or_default()),
                    bw - room * s,
                    fs,
                );
                text(pm, &f.semibold, &name, bx + 9.0 * s, cy, fs, TEXT);
                if c == Control::Fonts {
                    let d: &[&str] = if open { &UP } else { &DOWN };
                    icon(pm, d, bx + bw - 16.0 * s, cy, 16.0 * s, ICON_MUTED);
                }
            }
            _ => {}
        }
    }
    if let Some(bar) = lay.hint_bar {
        glass(
            pm,
            bar,
            bar.height as f32 / 2.0,
            GLASS_HINT,
            20.0 * s,
            false,
        );
        let fs = 12.5 * s;
        let cy = bar.top as f32 + bar.height as f32 / 2.0;
        let mut x = bar.left as f32 + 16.0 * s;
        for &(k, v) in hints(sc) {
            x += text(pm, &f.semibold, t(k), x, cy, fs, TEXT);
            x += text(pm, &f.regular, &format!(" {}", t(v)), x, cy, fs, ICON_MUTED);
            x += 18.0 * s;
        }
    }
    if let (Some(panel), Some(l)) = (lay.loupe, &sc.loupe) {
        draw_loupe(pm, panel, l, s);
    }
    if let Some((tip, label)) = &lay.tooltip {
        if let Some(path) = rr(*tip, 8.0 * s) {
            pm.fill_path(
                &path,
                &paint([18, 22, 32, 255]),
                FillRule::Winding,
                id,
                None,
            );
            pm.stroke_path(&path, &paint([255, 255, 255, 65]), &stroke(s), id, None);
        }
        text(
            pm,
            &f.semibold,
            label,
            tip.left as f32 + 10.0 * s,
            tip.top as f32 + tip.height as f32 / 2.0,
            12.5 * s,
            [255; 4],
        );
    }
    if let Some((pill, label)) = lay.warn {
        glass(pm, pill, pill.height as f32 / 2.0, GLASS, 24.0 * s, true);
        text(
            pm,
            &f.semibold,
            label,
            pill.left as f32 + 18.0 * s,
            pill.top as f32 + pill.height as f32 / 2.0,
            13.0 * s,
            TEXT,
        );
    }
}

/// `name` cut with an ellipsis to fit `max`.
pub(crate) fn clip_text(font: &FontRef<'_>, name: &str, max: f32, px: f32) -> String {
    if text_w(font, name, px) <= max {
        return name.to_string();
    }
    let mut out = String::new();
    for c in name.chars() {
        out.push(c);
        if text_w(font, &format!("{out}…"), px) > max {
            out.pop();
            break;
        }
    }
    out + "…"
}

pub(crate) fn draw_loupe(pm: &mut PixmapMut<'_>, panel: Rect, l: &Loupe<'_>, s: f32) {
    let f = fonts();
    let id = Transform::identity();
    if let Some(p) = rr(panel, 10.0 * s) {
        pm.fill_path(&p, &paint([24, 24, 27, 245]), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint([255, 255, 255, 31]), &stroke(1.0), id, None);
    }
    let c = loupe_cell(s);
    let (x0, y0) = (panel.left as f32 + 6.0 * s, panel.top as f32 + 6.0 * s);
    let half = LOUPE_CELLS / 2;
    for dy in -half..=half {
        for dx in -half..=half {
            let Some(px) = loupe_px(l, l.at.x + dx, l.at.y + dy) else {
                continue;
            };
            let cell = tiny_skia::Rect::from_xywh(
                x0 + (dx + half) as f32 * c,
                y0 + (dy + half) as f32 * c,
                c,
                c,
            );
            if let Some(cell) = cell {
                pm.fill_rect(cell, &paint([px[2], px[1], px[0], 255]), id, None);
            }
        }
    }
    let side = c * LOUPE_CELLS as f32;
    let grid = paint([255, 255, 255, 18]);
    for i in 1..LOUPE_CELLS {
        let at = i as f32 * c;
        for line in [
            tiny_skia::Rect::from_xywh(x0 + at, y0, 1.0, side),
            tiny_skia::Rect::from_xywh(x0, y0 + at, side, 1.0),
        ]
        .into_iter()
        .flatten()
        {
            pm.fill_rect(line, &grid, id, None);
        }
    }
    let mid = half as f32 * c;
    if let Some(p) = rrect(x0 + mid, y0 + mid, c, c, 0.0) {
        pm.stroke_path(&p, &paint([0, 0, 0, 200]), &stroke(3.0), id, None);
        pm.stroke_path(&p, &paint([255, 255, 255, 255]), &stroke(1.0), id, None);
    }
    if let Some(px) = loupe_px(l, l.at.x, l.at.y) {
        let cy = panel.bottom() as f32 - 16.0 * s;
        if let Some(p) = PathBuilder::from_circle(x0 + 8.0 * s, cy, 7.0 * s) {
            pm.fill_path(
                &p,
                &paint([px[2], px[1], px[0], 255]),
                FillRule::Winding,
                id,
                None,
            );
            pm.stroke_path(&p, &paint([255, 255, 255, 90]), &stroke(1.0), id, None);
        }
        let label = color_text(px, l.format);
        let room = panel.right() as f32 - x0 - 30.0 * s;
        let label = fit_text(&f.mono, &label, 11.5 * s, room);
        text(pm, &f.mono, &label, x0 + 22.0 * s, cy, 11.5 * s, TEXT);
    }
}

/// Copies `src` into the buffer inside the outline: the freeform selection stays undimmed.
/// A hard edge, the same one the exported image gets.
pub fn paint_region(pm: &mut PixmapMut<'_>, src: PixmapRef<'_>, pts: &[Pt]) {
    let Some(path) = annotate::polygon(pts) else {
        return;
    };
    let id = Transform::identity();
    let shader = tiny_skia::Pattern::new(
        src,
        tiny_skia::SpreadMode::Pad,
        tiny_skia::FilterQuality::Nearest,
        1.0,
        id,
    );
    let p = Paint {
        shader,
        blend_mode: BlendMode::Source,
        anti_alias: false,
        ..Paint::default()
    };
    pm.fill_path(&path, &p, FillRule::Winding, id, None);
}

pub fn button_at(lay: &Layout, p: Point) -> Option<Control> {
    lay.buttons
        .iter()
        .find(|(r, _)| r.contains(p))
        .map(|(_, c)| *c)
}

/// The element for a BGRA buffer: its colors with the channels swapped.
pub(crate) fn in_bgra(e: &annotate::Element) -> annotate::Element {
    let swap = |[r0, g0, b0]: [u8; 3]| [b0, g0, r0];
    let mut out = e.clone();
    out.color = swap(out.color);
    if let annotate::Kind::Patch(.., ink) = &mut out.kind {
        *ink = swap(*ink);
    }
    out
}

/// A few letters as the text tool would paint them, around `c`.
fn sample(
    pm: &mut PixmapMut<'_>,
    words: &str,
    look: TextLook,
    color: [u8; 3],
    c: (f32, f32),
    px: f32,
) {
    let (w, h) = annotate::text_size_family("", words, px);
    let at = Pt {
        x: c.0 - w / 2.0,
        y: c.1 - h / 2.0,
    };
    let el = annotate::Element {
        clear: 0,
        kind: annotate::Kind::Text(at, words.into(), "", None, look),
        color,
        // Undoes `annotate::text_px`.
        size: (px - 14.0) / 4.0,
    };
    draw_element(pm, &el);
}

/// Ends of a slider's line inside its control.
pub(crate) fn slide_span(b: Rect, s: f32) -> (f32, f32) {
    let edge = 8.0 * s;
    (b.left as f32 + edge, b.right() as f32 - edge)
}

fn slider(pm: &mut PixmapMut<'_>, b: Rect, which: Slide, t: &Draw<'_>, s: f32) {
    let id = Transform::identity();
    let f = fonts();
    let (x0, x1) = slide_span(b, s);
    let y = b.bottom() as f32 - 10.0 * s;
    let level = t.level(which).clamp(0.0, 1.0);
    let (hue, _) = t.own.unwrap_or_default();
    let mixed = |k: f32| match which {
        Slide::Hue => own_color(k, 0.5),
        _ => own_color(hue, k),
    };
    let colored = matches!(which, Slide::Hue | Slide::Shade);
    let knob = x0 + (x1 - x0) * level;
    if colored {
        const PARTS: i32 = 48;
        let w = (x1 - x0) / PARTS as f32;
        for i in 0..PARTS {
            let [r0, g0, b0] = mixed((i as f32 + 0.5) / PARTS as f32);
            let part = rrect(x0 + i as f32 * w, y - 4.0 * s, w + 1.0, 8.0 * s, 0.0);
            if let Some(p) = part {
                pm.fill_path(&p, &paint([r0, g0, b0, 255]), FillRule::Winding, id, None);
            }
        }
    } else {
        for (to, color) in [(x1, [255, 255, 255, 50]), (knob, BLUE)] {
            if let Some(p) = rrect(x0, y - 2.0 * s, (to - x0).max(1.0), 4.0 * s, 2.0 * s) {
                pm.fill_path(&p, &paint(color), FillRule::Winding, id, None);
            }
        }
        let look = t.look();
        let value = match which {
            Slide::Size => format!("{}", look.size),
            _ => format!("{}%", 100 - look.clear),
        };
        let (fs, line) = (12.0 * s, b.top as f32 + 8.0 * s);
        let name = Control::Slide(which).label();
        text(pm, &f.semibold, &name, b.left as f32, line, fs, ICON_MUTED);
        let w = text_w(&f.semibold, &value, fs);
        text(
            pm,
            &f.semibold,
            &value,
            b.right() as f32 - w,
            line,
            fs,
            TEXT,
        );
    }
    if let Some(p) = PathBuilder::from_circle(knob, y, 7.0 * s) {
        pm.fill_path(&p, &paint([255; 4]), FillRule::Winding, id, None);
        pm.stroke_path(&p, &paint([0, 0, 0, 90]), &stroke(s), id, None);
    }
}

/// An annotation in the BGRA buffer.
pub fn draw_element(pm: &mut PixmapMut<'_>, e: &annotate::Element) {
    annotate::draw(pm, &in_bgra(e));
}

/// Room the frame of a picked drawing takes.
pub(crate) fn mark_box(e: &annotate::Element, s: f32) -> Rect {
    let (a, b) = annotate::bounds(e);
    let gap = 3.0 * s;
    r(
        a.x - gap,
        a.y - gap,
        b.x - a.x + 2.0 * gap,
        b.y - a.y + 2.0 * gap,
    )
}

/// What a picked drawing is stretched by; a label also by its lower right corner.
pub(crate) fn grips(e: &annotate::Element) -> Vec<Pt> {
    let mut all = annotate::handles(&e.kind);
    if matches!(e.kind, annotate::Kind::Text(..)) {
        all.push(annotate::bounds(e).1);
    }
    all
}

fn mark_frame(pm: &mut PixmapMut<'_>, e: &annotate::Element, s: f32) {
    let id = Transform::identity();
    use annotate::Kind;
    let grips = grips(e);
    // A line and a rectangle show themselves: their grips are enough.
    if !matches!(e.kind, Kind::Arrow(..) | Kind::Line(..) | Kind::Rect(..))
        && let Some(p) = rr(mark_box(e, s), 4.0 * s)
    {
        pm.stroke_path(&p, &paint([0, 0, 0, 90]), &stroke(3.0 * s), id, None);
        pm.stroke_path(&p, &paint(ORANGE), &stroke(1.5 * s), id, None);
    }
    for g in grips {
        if let Some(p) = PathBuilder::from_circle(g.x, g.y, 5.0 * s) {
            pm.fill_path(
                &p,
                &paint([255, 255, 255, 255]),
                FillRule::Winding,
                id,
                None,
            );
            pm.stroke_path(&p, &paint(ORANGE), &stroke(2.0 * s), id, None);
        }
    }
}
