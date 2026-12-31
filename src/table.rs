//! Tables: column widths, cell contents and changes of structure.

use pulldown_cmark::Alignment;

use crate::markdown::Table;

/// Splits `available` among the columns.
///
/// `natural` is the width of each column without wrapping, `minimum` that of
/// its longest word. Columns are only as wide as they need to be; when they do
/// not fit, the space beyond the minimum goes to those with more text.
pub fn column_widths(natural: &[f64], minimum: &[f64], available: f64) -> Vec<f64> {
    let wanted: f64 = natural.iter().sum();
    if wanted <= available {
        return natural.to_vec();
    }
    let least: f64 = minimum.iter().sum();
    if least >= available {
        return minimum.iter().map(|m| m * available / least).collect();
    }
    let share = (available - least) / (wanted - least);
    natural
        .iter()
        .zip(minimum)
        .map(|(n, m)| m + (n - m) * share)
        .collect()
}

/// Turns the source of a cell into the text to edit: pipes are not escaped and
/// `<br>` is a line break.
pub fn decode_cell(source: &str) -> String {
    let mut text = source.replace("\\|", "|");
    for tag in ["<br>", "<br/>", "<br />"] {
        text = text.replace(tag, "\n");
    }
    text
}

pub fn encode_cell(text: &str) -> String {
    let mut source = text.replace('|', "\\|").replace('\n', "<br>");
    // Or it would escape the end of the cell.
    if source.ends_with('\\') {
        source.push(' ');
    }
    source
}

/// The contents of a table, for adding and removing rows and columns.
pub struct Grid {
    pub columns: Vec<Alignment>,
    pub rows: Vec<Vec<String>>,
}

impl Grid {
    pub fn new(columns: usize, rows: usize) -> Self {
        Grid {
            columns: vec![Alignment::None; columns],
            rows: vec![vec![String::new(); columns]; rows],
        }
    }

    pub fn read(table: &Table, text: &[u16]) -> Self {
        let read = |range: &std::ops::Range<usize>| String::from_utf16_lossy(&text[range.clone()]);
        Grid {
            columns: table.columns.clone(),
            rows: table
                .rows
                .iter()
                .map(|row| row.iter().map(|cell| read(&cell.range)).collect())
                .collect(),
        }
    }

    pub fn insert_row(&mut self, at: usize) {
        let row = vec![String::new(); self.columns.len()];
        self.rows.insert(at.min(self.rows.len()), row);
    }

    pub fn insert_column(&mut self, at: usize) {
        let at = at.min(self.columns.len());
        self.columns.insert(at, Alignment::None);
        for row in &mut self.rows {
            row.insert(at.min(row.len()), String::new());
        }
    }

    pub fn remove_column(&mut self, at: usize) {
        self.columns.remove(at);
        for row in &mut self.rows {
            if at < row.len() {
                row.remove(at);
            }
        }
    }

    /// Markdown source, with `prefix` before every line but the first.
    pub fn write(&self, prefix: &str) -> String {
        let line = |cells: &mut dyn Iterator<Item = &str>| -> String {
            cells.fold(String::from("|"), |line, cell| format!("{line} {cell} |"))
        };
        let rule = self.columns.iter().map(|alignment| match alignment {
            Alignment::None => "---",
            Alignment::Left => ":--",
            Alignment::Center => ":-:",
            Alignment::Right => "--:",
        });
        let mut lines: Vec<String> = self
            .rows
            .iter()
            .map(|row| line(&mut row.iter().map(String::as_str)))
            .collect();
        lines.insert(1.min(lines.len()), line(&mut rule.into_iter()));
        lines.join(&format!("\n{prefix}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        let min = [20.0, 20.0];
        assert_eq!(column_widths(&[50.0, 30.0], &min, 100.0), [50.0, 30.0]);
        assert_eq!(column_widths(&[20.0, 180.0], &min, 100.0), [20.0, 80.0]);
        assert_eq!(column_widths(&[60.0, 100.0], &min, 100.0), [40.0, 60.0]);
        assert_eq!(
            column_widths(&[90.0, 90.0], &[30.0, 90.0], 60.0),
            [15.0, 45.0]
        );
        assert!(column_widths(&[], &[], 60.0).is_empty());
    }

    #[test]
    fn cells_round_trip() {
        for text in ["a|b", "x\ny", "`a|b`", "end\\"] {
            let source = encode_cell(text);
            assert_eq!(decode_cell(&source).trim_end(), text);
            let page = format!("|{source}|\n|-|\n");
            let doc = crate::markdown::Document::parse(&page);
            assert_eq!(doc.tables()[0].rows[0].len(), 1, "{page}");
        }
    }

    #[test]
    fn structure() {
        let source = "|a|b\\|c|\n|:-:|-|\n|1|\n";
        let doc = crate::markdown::Document::parse(source);
        let text: Vec<u16> = source.encode_utf16().collect();
        let mut grid = Grid::read(&doc.tables()[0], &text);
        grid.insert_row(2);
        grid.insert_column(1);
        assert_eq!(
            grid.write("> "),
            "| a |  | b\\|c |\n> | :-: | --- | --- |\n> | 1 |  |  |\n> |  |  |  |"
        );
        grid.remove_column(0);
        assert_eq!(grid.columns.len(), 2);

        let empty = Grid::new(2, 2).write("");
        let doc = crate::markdown::Document::parse(&empty);
        assert_eq!(doc.tables()[0].rows.len(), 2);
        assert!(doc.tables()[0].rows.iter().flatten().all(|c| !c.missing));
    }
}
