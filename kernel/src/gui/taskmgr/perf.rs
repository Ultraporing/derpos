//! The Performance tab: graphs of the last 60 seconds. Above the load of all CPUs together and of every single
//! CPU, below the memory, the disks (read and written) and the network card (received and sent). A graph is a dark
//! box with a grid; each series is a line with the area under it filled. CPU and memory go from 0 to 100%, the
//! rates scale to their largest value in the window (at least 64 KiB/s).

use super::sample::{HISTORY, Ring, Sampler, bytes, percent};
use crate::gui::draw::{BLACK, Canvas, Rect};

/// Colors the graphs use and nothing else on the desktop (the regression test counts them).
pub const GRAPH_BACK: u32 = 0x0B1A12;
pub const GRID: u32 = 0x1F4A2E;
const CPU_LINE: u32 = 0x3DDC6F;
const CPU_FILL: u32 = 0x165A2C;
const MEM_LINE: u32 = 0xB46CE6;
const MEM_FILL: u32 = 0x4A2A66;
const READ_LINE: u32 = 0xE6A532;
const WRITE_LINE: u32 = 0xE6503C;
const IN_LINE: u32 = 0x3CA8E6;
const OUT_LINE: u32 = 0xE6E05A;
const CAPTION: i32 = 18;

/// One series of a graph: values, the line and the fill color (None: only the line).
type Series<'a> = (&'a Ring, u32, Option<u32>);

/// A graph of `series` scaled to `top` in `r`.
fn graph(c: &mut Canvas, r: Rect, series: &[Series<'_>], top: u64) {
    if r.w < 8 || r.h < 8 {
        return;
    }
    c.fill(r, GRAPH_BACK);
    let inner = Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2);
    for k in 1..4 {
        c.fill(Rect::new(inner.x, inner.y + inner.h * k / 4, inner.w, 1), GRID);
    }
    for k in 1..6 {
        c.fill(Rect::new(inner.x + inner.w * k / 6, inner.y, 1, inner.h), GRID);
    }
    c.frame(r, GRID);
    let top = top.max(1);
    // the newest value at the right edge, one step per second to the left
    let step =
        |i: usize, len: usize| inner.x + inner.w - 1 - ((len - 1 - i) as i32 * (inner.w - 1) / (HISTORY - 1) as i32);
    let level = |v: u64| inner.y + inner.h - 1 - (v.min(top) * (inner.h - 1) as u64 / top) as i32;
    let bottom = inner.y + inner.h - 1;
    for &(ring, line, fill) in series {
        let values = ring.values();
        let len = values.len();
        let mut last: Option<(i32, i32)> = None;
        for (i, &value) in values.iter().enumerate() {
            let (x, y) = (step(i, len), level(value));
            // from the previous point, column by column: the fill under the line, then the line itself
            let (px, py) = last.unwrap_or((x, y));
            let span = (x - px).max(1);
            let mut previous = py;
            for xx in (if last.is_some() { px + 1 } else { x })..=x {
                let yy = py + (y - py) * (xx - px) / span;
                if let Some(f) = fill {
                    c.fill(Rect::new(xx, yy + 1, 1, bottom - yy), f);
                }
                c.fill(Rect::new(xx, yy.min(previous), 1, (yy - previous).abs() + 1), line);
                previous = yy;
            }
            last = Some((x, y));
        }
    }
}

fn caption(c: &mut Canvas, r: Rect, text: &str) {
    c.label(r.x, r.y, text, (r.w / 8).max(0), BLACK);
}

/// A rate graph's top: its largest value, at least 64 KiB/s.
fn rate_top(a: &Ring, b: &Ring) -> u64 {
    a.max().max(b.max()).max(64 * 1024)
}

pub fn draw(c: &mut Canvas, area: Rect, s: &Sampler) {
    if area.w < 40 || area.h < 80 {
        return;
    }
    let gap = 8;
    let cpus = s.cpu.len();
    let count = cpus + 1; // all CPUs, then each
    // up to six graphs in one row, more in rows of at most eight
    let columns = if count <= 6 { count } else { count.div_ceil(2).min(8) } as i32;
    let rows = count.div_ceil(columns as usize).max(1) as i32;
    let upper_h = area.h * 3 / 5;
    let cell_w = (area.w - (columns - 1) * gap) / columns;
    let cell_h = (upper_h - (rows - 1) * gap) / rows;
    for n in 0..count {
        let (col, row) = ((n as i32) % columns, (n as i32) / columns);
        let cell = Rect::new(area.x + col * (cell_w + gap), area.y + row * (cell_h + gap), cell_w, cell_h);
        let (ring, name) = match n {
            0 => (&s.total, alloc::string::String::from("CPU total")),
            n => (&s.cpu[n - 1], alloc::format!("CPU {}", n - 1)),
        };
        caption(c, cell, &alloc::format!("{name}  {}", percent(ring.last())));
        let r = Rect::new(cell.x, cell.y + CAPTION, cell.w, cell.h - CAPTION);
        graph(c, r, &[(ring, CPU_LINE, Some(CPU_FILL))], 1000);
    }
    let lower = Rect::new(area.x, area.y + upper_h + gap, area.w, area.h - upper_h - gap);
    let third = (lower.w - 2 * gap) / 3;
    let cell = |k: i32| Rect::new(lower.x + k * (third + gap), lower.y, third, lower.h);
    let graph_of = |r: Rect| Rect::new(r.x, r.y + 2 * CAPTION, r.w, r.h - 2 * CAPTION);
    let m = cell(0);
    caption(c, m, &alloc::format!("Memory  {}", percent(s.memory.last())));
    let free = s.heap.1.saturating_sub(s.heap.0);
    caption(
        c,
        Rect::new(m.x, m.y + CAPTION, m.w, CAPTION),
        &alloc::format!("{} used, {} free", bytes(s.heap.0), bytes(free)),
    );
    graph(c, graph_of(m), &[(&s.memory, MEM_LINE, Some(MEM_FILL))], 1000);
    let d = cell(1);
    caption(c, d, "Disk  (read, written)");
    let rates = alloc::format!("{}/s, {}/s", bytes(s.disk_read.last()), bytes(s.disk_write.last()));
    caption(c, Rect::new(d.x, d.y + CAPTION, d.w, CAPTION), &rates);
    let top = rate_top(&s.disk_read, &s.disk_write);
    graph(c, graph_of(d), &[(&s.disk_read, READ_LINE, None), (&s.disk_write, WRITE_LINE, None)], top);
    let n = cell(2);
    caption(c, n, "Network  (in, out)");
    let rates = alloc::format!("{}/s, {}/s", bytes(s.net_in.last()), bytes(s.net_out.last()));
    caption(c, Rect::new(n.x, n.y + CAPTION, n.w, CAPTION), &rates);
    let top = rate_top(&s.net_in, &s.net_out);
    graph(c, graph_of(n), &[(&s.net_in, IN_LINE, None), (&s.net_out, OUT_LINE, None)], top);
}
