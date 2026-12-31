use super::*;

pub fn layout(sc: &Scene<'_>) -> Layout {
    let s = sc.scale;
    let f = fonts();
    let mut out = Layout::default();
    let blur = (24.0 * s).ceil() as i32;
    if let Some(sel) = sc.selection {
        let label = format!("{} × {}", sel.width, sel.height);
        let (w, h) = (text_w(&f.mono, &label, 11.0 * s) + 16.0 * s, 20.0 * s);
        let pill = above_or_inside(sel, sc.monitor, w, h, 8.0 * s, s);
        out.bounds = union(out.bounds, inflate(pill, blur));
        out.size_pill = Some((pill, label));
        out.bounds = union(out.bounds, inflate(sel, (10.0 * s) as i32));
        if sc.confirmed && !sc.dragging {
            let lasso = sc.tools.as_ref().is_some_and(|t| t.lasso.is_some());
            let items: Vec<Option<Button>> = BAR
                .into_iter()
                .filter(|b| {
                    !lasso
                        || !matches!(
                            b,
                            Some(
                                Button::Text
                                    | Button::Translate
                                    | Button::Place
                                    | Button::Record
                                    | Button::Scroll
                            )
                        )
                })
                .collect();
            let width = |b: Option<Button>| match b {
                Some(Button::Copy) => primary_w(s),
                Some(_) => BTN * s,
                None => 9.0 * s,
            };
            let tw = 2.0 * BAR_PAD * s
                + items.iter().map(|b| width(*b)).sum::<f32>()
                + (items.len() - 1) as f32 * GAP * s;
            let th = (BTN + 2.0 * BAR_PAD) * s;
            let gap = 14.0 * s;
            let mon = sc.monitor;
            let x = (sel.left as f32)
                .min(mon.right() as f32 - tw - gap)
                .max(mon.left as f32 + gap);
            let below = sel.bottom() as f32 + gap;
            let above = sel.top as f32 - gap - th - 38.0 * s;
            let y = if below + th + gap <= mon.bottom() as f32 {
                below
            } else if above >= mon.top as f32 + gap {
                sel.top as f32 - gap - th
            } else {
                sel.bottom() as f32 - th - gap
            };
            let y = y.min(mon.bottom() as f32 - th - gap);
            let bar = r(x, y, tw, th);
            let mut bx = x + BAR_PAD * s;
            let by = y + BAR_PAD * s;
            for b in items {
                let w = width(b);
                match b {
                    Some(b) => out
                        .buttons
                        .push((r(bx, by, w, BTN * s), Control::Action(b))),
                    None => out
                        .dividers
                        .push(r(bx + 4.0 * s, by + 8.0 * s, s, 20.0 * s)),
                }
                bx += w + GAP * s;
            }
            out.bounds = union(out.bounds, inflate(bar, (40.0 * s) as i32));
            out.toolbar = Some(bar);
        }
    } else if let Some(hv) = &sc.hover {
        let tag = text_w(&f.semibold, hv.target.label(), 13.0 * s) + 18.0 * s;
        let rest = text_w(&f.regular, &hover_text(hv), 13.0 * s);
        let (w, h) = (6.0 * s + tag + 8.0 * s + rest + 12.0 * s, 32.0 * s);
        let mon = sc.monitor;
        let x = (hv.rect.left as f32)
            .min(mon.right() as f32 - w)
            .max(mon.left as f32);
        let below = hv.rect.bottom() as f32 + 14.0 * s;
        let y = if below + h <= mon.bottom() as f32 {
            below
        } else {
            (hv.rect.bottom() as f32 - h - 14.0 * s).max(mon.top as f32)
        };
        let pill = r(x, y, w, h);
        out.bounds = union(out.bounds, inflate(pill, blur));
        out.bounds = union(out.bounds, inflate(hv.rect, (8.0 * s) as i32));
        out.hover_pill = Some(pill);
    }
    if let Some(pts) = sc.tools.as_ref().and_then(|t| t.lasso) {
        for p in pts {
            let dot = r(p.x - 4.0, p.y - 4.0, 8.0, 8.0);
            out.bounds = union(out.bounds, dot);
        }
    }
    if let Some(t) = sc.tools.as_ref().filter(|t| !sc.dragging && !t.rail_hidden) {
        rail_layout(&mut out, sc, t);
    }
    if !sc.dragging {
        let fs = 12.5 * s;
        let hints = hints(sc);
        let mut w = 32.0 * s + 18.0 * s * (hints.len() - 1) as f32;
        for &(k, v) in hints {
            w += text_w(&f.semibold, t(k), fs) + text_w(&f.regular, &format!(" {}", t(v)), fs);
        }
        let h = 34.0 * s;
        let m = sc.cursor_monitor;
        // Hints are a help, not a control: on a narrow monitor they stay out of the way.
        if w + 48.0 * s <= m.width as f32 {
            let bar = r(
                m.left as f32 + (m.width as f32 - w) / 2.0,
                m.bottom() as f32 - 24.0 * s - h,
                w,
                h,
            );
            if out.toolbar.is_none_or(|t| t.intersect(bar).is_none()) {
                out.bounds = union(out.bounds, inflate(bar, blur));
                out.hint_bar = Some(bar);
            }
        }
    }
    if let Some(l) = &sc.loupe {
        let (side, mon) = (loupe_side(s), sc.cursor_monitor);
        let (w, h) = (side + 12.0 * s, side + 38.0 * s);
        let off = 22.0 * s;
        let (x, y) = (l.at.x as f32, l.at.y as f32);
        let px = if x + off + w > mon.right() as f32 {
            x - off - w
        } else {
            x + off
        };
        let py = if y + off + h > mon.bottom() as f32 {
            y - off - h
        } else {
            y + off
        };
        let panel = r(px, py, w, h);
        out.bounds = union(out.bounds, inflate(panel, 2));
        out.loupe = Some(panel);
    }
    if !sc.dragging
        && let Some(hovered) = sc.hover_button
        && let Some((button, _)) = out.buttons.iter().find(|(_, c)| *c == hovered)
    {
        let mon = if matches!(hovered, Control::Action(_)) {
            sc.monitor
        } else {
            sc.tools.as_ref().map_or(sc.monitor, |tools| tools.monitor)
        };
        let margin = 10.0 * s;
        let room = (mon.width as f32 - margin * 2.0).max(1.0);
        let label = fit_text(
            &f.semibold,
            &hovered.label(),
            12.5 * s,
            (room - 20.0 * s).max(1.0),
        );
        let w = (text_w(&f.semibold, &label, 12.5 * s) + 20.0 * s).min(room);
        let h = 32.0 * s;
        let x = (button.left as f32 + (button.width as f32 - w) / 2.0).clamp(
            mon.left as f32 + margin,
            (mon.right() as f32 - w - margin).max(mon.left as f32 + margin),
        );
        let above = button.top as f32 - h - 8.0 * s;
        let y = if above >= mon.top as f32 + margin {
            above
        } else {
            button.bottom() as f32 + 8.0 * s
        };
        let (x, y) = if matches!(hovered, Control::Action(_)) {
            (x, y)
        } else {
            let right = button.right() as f32 + 8.0 * s;
            let x = if right + w <= mon.right() as f32 - margin {
                right
            } else {
                button.left as f32 - w - 8.0 * s
            };
            (
                x.max(mon.left as f32 + margin),
                button.top as f32 + (button.height as f32 - h) / 2.0,
            )
        };
        let tip = r(
            x,
            y.clamp(
                mon.top as f32,
                (mon.bottom() as f32 - h).max(mon.top as f32),
            ),
            w,
            h,
        );
        out.bounds = union(out.bounds, inflate(tip, (12.0 * s) as i32));
        out.tooltip = Some((tip, label));
    }
    out
}

pub(crate) const LOUPE_CELLS: i32 = 11;

pub(crate) fn loupe_cell(s: f32) -> f32 {
    (12.0 * s).round()
}

pub(crate) fn loupe_side(s: f32) -> f32 {
    loupe_cell(s) * LOUPE_CELLS as f32
}

pub(crate) fn place_warning(out: &mut Layout, label: &'static str, mon: Rect, s: f32) {
    let w = text_w(&fonts().semibold, label, 13.0 * s) + 36.0 * s;
    let x = mon.left as f32 + (mon.width as f32 - w) / 2.0;
    let pill = r(x, mon.top as f32 + 24.0 * s, w, 36.0 * s);
    out.bounds = union(out.bounds, inflate(pill, (24.0 * s).ceil() as i32));
    out.warn = Some((pill, label));
}

pub(crate) fn hints(sc: &Scene<'_>) -> &'static [(&'static str, &'static str)] {
    let t = sc.tools.as_ref();
    let painting = t.is_some_and(|t| t.tool.is_some());
    match (t.is_some_and(|t| t.lasso_mode), sc.confirmed) {
        (_, false) if painting => &HINTS_PAINT,
        (true, true) if !painting => &HINTS_LASSO_DONE,
        (true, false) => &HINTS_LASSO,
        (_, true) => &HINTS_SELECTED,
        _ => &HINTS,
    }
}

/// Tool rail at the monitor's edge and the options of the active tool beside it.
/// The rail moves to the other edge when a selection would sit under it.
pub(crate) fn rail_layout(out: &mut Layout, sc: &Scene<'_>, t: &Draw<'_>) {
    let s = sc.scale;
    let mon = t.monitor;
    let (bw, bh) = (RAIL_BTN.0 * s, RAIL_BTN.1 * s);
    let (pad, gap, sep) = (6.0 * s, 2.0 * s, 13.0 * s);
    let items: Vec<Option<Control>> = [Some(Control::Select), Some(Control::Lasso), None]
        .into_iter()
        .chain(TOOLS.iter().map(|&t| Some(Control::Tool(t))))
        .chain([None, Some(Control::Picker)])
        .chain([None, Some(Control::Undo), Some(Control::Redo)])
        .collect();
    let sw = RAIL_W * s;
    let grip = 14.0 * s;
    let sh = 2.0 * pad
        + grip
        + items
            .iter()
            .map(|c| if c.is_some() { bh } else { sep })
            .sum::<f32>()
        + (items.len() - 1) as f32 * gap;
    let edge = 24.0 * s;
    let left = mon.left as f32 + edge;
    let reach = left + sw + 12.0 * s + OPTS_W * s;
    let covered = sc.selection.is_some_and(|sel| (sel.left as f32) < reach);
    let x = if covered {
        mon.right() as f32 - edge - sw
    } else {
        left
    };
    let y = mon.top as f32 + (mon.height as f32 - sh) / 2.0;
    let (x, y) = t.rail_at.map_or((x, y), |p| {
        let right = (mon.right() as f32 - sw).max(mon.left as f32);
        let bottom = (mon.bottom() as f32 - sh).max(mon.top as f32);
        (
            (p.x as f32).clamp(mon.left as f32, right),
            (p.y as f32).clamp(mon.top as f32, bottom),
        )
    });
    let covered = match t.rail_at {
        Some(_) => x + sw + 12.0 * s + OPTS_W * s > mon.right() as f32,
        None => covered,
    };
    let rail = r(x, y, sw, sh);
    out.grip = Some(r(x, y, sw, pad + grip));
    let bx = x + pad;
    let mut by = y + pad + grip;
    let mut first_tool = y;
    let mut picker_y = y;
    for c in items {
        match c {
            Some(c) => {
                if c == Control::Tool(TOOLS[0]) {
                    first_tool = by;
                }
                if c == Control::Picker {
                    picker_y = by;
                }
                out.buttons.push((r(bx, by, bw, bh), c));
                by += bh + gap;
            }
            None => {
                out.dividers
                    .push(r(bx + 8.0 * s, by + 6.0 * s, 28.0 * s, s));
                by += sep + gap;
            }
        }
    }
    out.bounds = union(out.bounds, inflate(rail, (40.0 * s) as i32));
    out.strip = Some(rail);

    let short = t.picker || t.panel == Some(Tool::Blur);
    let ow = if short { LIST_W } else { OPTS_W } * s;
    let ox = if covered {
        x - 12.0 * s - ow
    } else {
        x + sw + 12.0 * s
    };
    if t.picker {
        let row = 30.0 * s;
        let rows = ColorFormat::ALL.len() as f32;
        let h = rows * row + 16.0 * s;
        let top = (picker_y - h / 2.0).min(mon.bottom() as f32 - h - 12.0 * s);
        for i in 0..ColorFormat::ALL.len() {
            let cell = r(
                ox + 8.0 * s,
                top + 8.0 * s + i as f32 * row,
                ow - 16.0 * s,
                row,
            );
            out.buttons.push((cell, Control::ColorFormat(i)));
        }
        let opts = r(ox, top, ow, h);
        out.bounds = union(out.bounds, inflate(opts, (40.0 * s) as i32));
        out.options = Some(opts);
        return;
    }
    let Some(tool) = t.panel else { return };
    let rows = option_rows(tool, t);
    let gap = |i: usize| {
        let next: Option<&Row> = rows.get(i + 1);
        next.map_or(0.0, |r| if r.line { 15.0 } else { 6.0 })
    };
    let high: f32 = rows.iter().enumerate().map(|(i, r)| r.h + gap(i)).sum();
    let h = (high + 24.0) * s;
    let lowest = mon.bottom() as f32 - h - 12.0 * s;
    let top = (first_tool - 6.0 * s).min(lowest).max(mon.top as f32);
    let inner = ow - 24.0 * s;
    let mut cy = top + 12.0 * s;
    for (i, row) in rows.iter().enumerate() {
        let (cw, ch) = (row.w * s, row.h * s);
        let step = (inner - cw) / row.cols.saturating_sub(1).max(1) as f32;
        for (k, c) in row.items.iter().enumerate() {
            let cx = ox + 12.0 * s + k as f32 * step;
            out.buttons.push((r(cx, cy, cw, ch), *c));
        }
        cy += ch;
        if rows.get(i + 1).is_some_and(|r| r.line) {
            out.dividers.push(r(ox + 12.0 * s, cy + 7.0 * s, inner, s));
        }
        cy += gap(i) * s;
    }
    let opts = r(ox, top, ow, h);
    out.bounds = union(out.bounds, inflate(opts, (40.0 * s) as i32));
    out.options = Some(opts);
}

/// Controls of one size side by side: the first and the last of `cols` touch the margins.
struct Row {
    items: Vec<Control>,
    cols: usize,
    w: f32,
    h: f32,
    /// A thin line above parts it from the row before.
    line: bool,
}

fn option_rows(tool: Tool, t: &Draw<'_>) -> Vec<Row> {
    let wide = OPTS_W - 24.0;
    let mut rows = Vec::new();
    let mut put = |items: Vec<Control>, cols: usize, (w, h): (f32, f32), line: bool| {
        rows.push(Row {
            items,
            cols,
            w,
            h,
            line,
        });
    };
    let every = |n: usize, f: fn(usize) -> Control| (0..n).map(f).collect::<Vec<_>>();
    if tool == Tool::Blur {
        put(
            vec![Control::Gauss(false), Control::Gauss(true)],
            2,
            (36.0, 36.0),
            false,
        );
        put(
            (0..3).map(Control::Strength).collect(),
            3,
            (32.0, 32.0),
            true,
        );
        put(every(3, Control::Size), 3, (28.0, 28.0), true);
        return rows;
    }
    if let (Tool::Text, Some(from)) = (tool, t.fonts) {
        put(vec![Control::Fonts], 1, (wide, 30.0), false);
        let last = snapling_core::fonts::families().len();
        for i in (from..=last).take(FONT_ROWS) {
            put(vec![Control::FontAt(i)], 1, (wide, 26.0), i == from);
        }
        return rows;
    }
    let mut colors = every(COLORS.len(), Control::Color);
    colors.push(Control::Own);
    put(colors, COLORS.len() + 1, (22.0, 26.0), false);
    if t.own.is_some() {
        put(vec![Control::Slide(Slide::Hue)], 1, (wide, 22.0), false);
        put(vec![Control::Slide(Slide::Shade)], 1, (wide, 22.0), false);
    }
    let cell = (49.0, 36.0);
    let mut grid = |items: Vec<Control>| {
        for (i, row) in items.chunks(4).enumerate() {
            put(row.to_vec(), 4, cell, i == 0);
        }
    };
    match tool {
        Tool::Arrow => {
            grid(every(Head::ENDS.len(), Control::Head));
            grid(every(Head::STARTS.len(), Control::Tail));
            grid(every(Dash::EVERY.len(), Control::Dash));
            // A straight one cannot be turned into a way by hand.
            let straight = |e: &annotate::Element| matches!(e.kind, annotate::Kind::Arrow(..));
            let by_hand = usize::from(!t.mark.is_some_and(straight));
            grid(every(Route::EVERY.len() + by_hand, Control::Route));
        }
        Tool::Text => {
            grid(every(TextStyle::EVERY.len(), Control::TextStyle));
            put(vec![Control::Fonts], 1, (wide, 30.0), true);
            let mut faces = vec![Control::Bold, Control::Italic];
            faces.extend(every(Align::EVERY.len(), Control::Align));
            put(faces, 5, (38.0, 32.0), false);
        }
        Tool::Step => {
            grid(every(StepStyle::EVERY.len(), Control::StepStyle));
            put(
                every(Count::EVERY.len(), Control::Count),
                3,
                (66.0, 30.0),
                true,
            );
            put(
                vec![Control::Number(false), Control::Number(true)],
                2,
                (38.0, 30.0),
                false,
            );
        }
        _ => {}
    }
    // A cover is always whole: there is nothing to set but its color.
    if tool != Tool::Redact {
        put(vec![Control::Slide(Slide::Size)], 1, (wide, 34.0), true);
        put(vec![Control::Slide(Slide::Clear)], 1, (wide, 34.0), false);
    }
    rows
}

pub(crate) fn hover_text(hv: &Hover<'_>) -> String {
    let tail = t("колесо — уровень · клик — выбрать");
    if hv.app.is_empty() {
        tail.into()
    } else {
        format!("{} · {tail}", hv.app)
    }
}
