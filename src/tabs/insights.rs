//! Insights: every finding with its evidence, and what was checked and
//! found to be fine.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::App;
use crate::ui::kit::{self, k, m, seg, t, tone, w, Seg};
use crate::ui::palette as p;

pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    let findings = &app.model.findings;
    let checks = &app.model.checks;
    if findings.is_empty() {
        fine(buf, area, app);
        return;
    }
    // Lines each finding needs at this width.
    let cells = area.width.saturating_sub(7) as usize;
    let bodies: Vec<Vec<String>> = findings
        .iter()
        .map(|f| f.body.iter().flat_map(|l| wrap(l, cells)).collect())
        .collect();
    let heights: Vec<u16> = bodies.iter().map(|b| b.len() as u16 + 2).collect();
    let want = heights.iter().sum::<u16>() + 1 + u16::from(area.height > 24);
    let below = checks.len() as u16 + 2;
    // The findings give way last: the checks shrink, then go.
    let least = if area.height >= 24 { below.min(6) } else { 0 };
    let (now, rest) = kit::top(area, want.max(5).min(area.height.saturating_sub(least)));
    let (now, rest) = if rest.height < 4 {
        (area, Rect::default())
    } else {
        (now, rest)
    };
    let sel = app.finding.min(findings.len() - 1);
    let title = if findings.len() == 1 {
        "1".to_string()
    } else {
        format!("{}, worst first", findings.len())
    };
    let r = kit::panel(buf, now, &[w("now")], &[m(title)]);
    let first = kit::scroll(sel, &heights, r.height + 1);
    let mut dy = u16::from(heights.iter().sum::<u16>() < r.height);
    for (i, f) in findings.iter().enumerate().skip(first) {
        if dy >= r.height {
            break;
        }
        let to = f.target.tab().label();
        let go: Vec<Seg> = if i == sel {
            vec![k("Enter"), m(format!(" {to}"))]
        } else {
            vec![m(to)]
        };
        let head = [
            seg("\u{25cf}", tone(f.sev.tone())),
            w(format!("  {}", f.title)),
        ];
        kit::line(buf, r, dy, &head, &go);
        for (q, l) in bodies[i].iter().enumerate() {
            kit::line(buf, r, dy + 1 + q as u16, &[t(format!("   {l}"))], &[]);
        }
        if i == sel {
            kit::select(buf, r, dy, heights[i] - 1);
        }
        dy += heights[i];
    }
    if first > 0 || dy > r.height + 1 {
        kit::foot(buf, now, &[m("\u{2191}\u{2193} for the rest")]);
    }
    if rest.height > 0 {
        fine(buf, rest, app);
    }
}

fn wrap(text: &str, cells: usize) -> Vec<String> {
    let mut out: Vec<String> = vec![String::new()];
    for word in text.split_whitespace() {
        let line = out.last_mut().expect("starts with one");
        let have = crate::ui::format::cells(line);
        if have > 0 && have + 1 + crate::ui::format::cells(word) > cells.max(10) {
            out.push(word.to_string());
        } else {
            if have > 0 {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    out
}

fn fine(buf: &mut Buffer, area: Rect, app: &App) {
    let checks = &app.model.checks;
    let r = kit::panel(buf, area, &[w("checked and fine")], &[]);
    let top = u16::from(r.height > checks.len() as u16);
    if checks.is_empty() {
        kit::line(buf, r, 0, &[m("Nothing could be checked yet.")], &[]);
    }
    let cells = r.width.saturating_sub(18) as usize;
    let mut dy = top;
    for c in checks {
        let mark = if c.ok == Some(true) {
            seg("\u{2713} ", p::green())
        } else {
            t("  ")
        };
        let label = [mark, t(format!("{:<16}", c.what))];
        kit::line(buf, r, dy, &label, &[]);
        let room = r.height.saturating_sub(dy) as usize;
        let lines = wrap(&c.text, cells);
        let text = kit::split(r, 18).1;
        for l in lines.iter().take(room.min(2)) {
            kit::line(buf, text, dy, &[m(l.clone())], &[]);
            dy += 1;
        }
    }
}
