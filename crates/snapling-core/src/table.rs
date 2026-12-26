//! Words read from a picture, back into the rows and columns they stood in.

/// A word or a run of words with its place: left, top, right, bottom.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub at: [f32; 4],
}

impl Word {
    fn height(&self) -> f32 {
        self.at[3] - self.at[1]
    }

    fn middle(&self) -> f32 {
        (self.at[1] + self.at[3]) / 2.0
    }
}

/// Cells back from `tsv`.
pub fn cells_of(tsv: &str) -> Vec<Vec<String>> {
    tsv.lines()
        .map(|l| l.split('\t').map(str::to_string).collect())
        .collect()
}

/// More of a table than of a text: most of its rows have several cells.
pub fn is_mostly(table: &[Vec<String>]) -> bool {
    let full = |r: &&Vec<String>| r.iter().filter(|c| !c.is_empty()).count() > 1;
    table.iter().filter(full).count() * 3 >= table.len() * 2
}

/// `None` when it is not a table: fewer than two rows with several cells.
/// Every row has the same number of cells; an empty one stays empty.
pub fn table(words: &[Word]) -> Option<Vec<Vec<String>>> {
    let rows: Vec<Vec<Word>> = rows(words).into_iter().map(cells).collect();
    // A title over the table covers several columns and says nothing about them.
    let columns = columns(rows.iter().filter(|r| r.len() > 1).flatten());
    if rows.iter().filter(|r| r.len() > 1).count() < 2 || columns.len() < 2 {
        return None;
    }
    let out = rows.iter().map(|row| {
        let mut line = vec![String::new(); columns.len()];
        for cell in row {
            let cell_at = column(&columns, cell);
            if !line[cell_at].is_empty() {
                line[cell_at].push(' ');
            }
            line[cell_at].push_str(&cell.text);
        }
        line
    });
    Some(out.collect())
}

/// For the clipboard: spreadsheets put every cell in its place.
pub fn tsv(table: &[Vec<String>]) -> String {
    let clean = |cell: &String| cell.replace(['\t', '\r', '\n'], " ");
    let lines: Vec<String> = table
        .iter()
        .map(|row| row.iter().map(clean).collect::<Vec<_>>().join("\t"))
        .collect();
    lines.join("\r\n")
}

/// Words on one line, top to bottom.
fn rows(words: &[Word]) -> Vec<Vec<Word>> {
    let mut words: Vec<Word> = words
        .iter()
        .filter(|w| !w.text.trim().is_empty() && w.height() > 0.0)
        .cloned()
        .collect();
    words.sort_by(|a, b| a.middle().total_cmp(&b.middle()));
    let mut out: Vec<Vec<Word>> = Vec::new();
    for w in words {
        let same = out.last().is_some_and(|row| {
            let middle = row.iter().map(Word::middle).sum::<f32>() / row.len() as f32;
            let height = row.iter().map(Word::height).fold(w.height(), f32::min);
            (w.middle() - middle).abs() < height * 0.6
        });
        match out.last_mut().filter(|_| same) {
            Some(row) => row.push(w),
            None => out.push(vec![w]),
        }
    }
    out
}

/// Joins the words of a cell: a space is narrower than the gap between columns.
fn cells(mut row: Vec<Word>) -> Vec<Word> {
    row.sort_by(|a, b| a.at[0].total_cmp(&b.at[0]));
    let mut out: Vec<Word> = Vec::new();
    for w in row {
        match out.last_mut() {
            Some(c) if w.at[0] - c.at[2] < c.height().max(w.height()) * 0.8 => {
                c.text.push(' ');
                c.text.push_str(&w.text);
                c.at = [
                    c.at[0],
                    c.at[1].min(w.at[1]),
                    c.at[2].max(w.at[2]),
                    c.at[3].max(w.at[3]),
                ];
            }
            _ => out.push(w),
        }
    }
    out
}

/// Left and right edges of the columns: cells of one column stand over each other.
// ponytail: a cell wide enough to reach the next column glues the two; ruled lines would tell them.
fn columns<'a>(cells: impl Iterator<Item = &'a Word>) -> Vec<(f32, f32)> {
    let mut spans: Vec<(f32, f32)> = cells.map(|c| (c.at[0], c.at[2])).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f32, f32)> = Vec::new();
    for s in spans {
        match out.last_mut() {
            Some(c) if s.0 < c.1 => c.1 = c.1.max(s.1),
            _ => out.push(s),
        }
    }
    out
}

/// The column a cell starts in, or the nearest one.
fn column(columns: &[(f32, f32)], cell: &Word) -> usize {
    let far = |c: &(f32, f32)| (c.0 - cell.at[0]).max(cell.at[0] - c.1).max(0.0);
    (0..columns.len())
        .min_by(|a, b| far(&columns[*a]).total_cmp(&far(&columns[*b])))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, x: f32, y: f32) -> Word {
        let wide = text.chars().count() as f32 * 8.0;
        Word {
            text: text.into(),
            at: [x, y, x + wide, y + 16.0],
        }
    }

    #[test]
    fn a_price_list_keeps_its_cells() {
        let words = [
            w("Прайс", 100.0, 0.0),
            w("на", 146.0, 0.0),
            w("декабрь", 168.0, 1.0),
            w("Товар", 10.0, 40.0),
            w("Цена", 200.0, 41.0),
            w("Штук", 300.0, 39.0),
            w("Кабель", 10.0, 70.0),
            w("USB", 64.0, 71.0),
            w("350", 208.0, 70.0),
            w("12", 300.0, 70.0),
            // No price here.
            w("Мышь", 10.0, 100.0),
            w("4", 300.0, 102.0),
        ];
        let got = table(&words).unwrap();
        assert_eq!(got[0].iter().filter(|c| !c.is_empty()).count(), 1);
        assert_eq!(got[1], ["Товар", "Цена", "Штук"]);
        assert_eq!(got[2], ["Кабель USB", "350", "12"]);
        assert_eq!(got[3], ["Мышь", "", "4"]);
        assert!(tsv(&got).ends_with("Мышь\t\t4"));
        assert_eq!(cells_of(&tsv(&got)), got);
        assert!(is_mostly(&got));
    }

    #[test]
    fn plain_text_is_not_a_table() {
        let words = [
            w("Просто", 0.0, 0.0),
            w("строка", 54.0, 0.0),
            w("и", 0.0, 20.0),
        ];
        assert_eq!(table(&words), None);
        assert_eq!(table(&[]), None);
    }
}
