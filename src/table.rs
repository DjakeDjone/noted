//! Markdown tables as cells, to move between them, add and remove rows and columns, and write
//! the table back with its pipes lined up.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, PartialEq)]
pub struct Table {
    /// The header, then the other rows; the divider row is `aligns`.
    pub rows: Vec<Vec<String>>,
    pub aligns: Vec<Align>,
}

/// The cells of a table line, between unescaped pipes, trimmed.
// shortcut: a `|` inside `code` splits the cell, as GitHub's tables do; parse inline code if that bites.
pub fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = if line.ends_with('|') && !line.ends_with("\\|") { &line[..line.len() - 1] } else { line };
    let mut cells = vec![String::new()];
    let mut escaped = false;
    for c in line.chars() {
        if c == '|' && !escaped {
            cells.push(String::new());
        } else {
            cells.last_mut().unwrap().push(c);
        }
        escaped = c == '\\' && !escaped;
    }
    cells.iter().map(|cell| cell.trim().to_string()).collect()
}

/// Which cell of a table line the byte offset `at` is in.
pub fn cell_at(line: &str, at: usize) -> usize {
    let before = &line[..at];
    let pipes = before.match_indices('|').filter(|(ix, _)| !before[..*ix].ends_with('\\')).count();
    if line.trim_start().starts_with('|') { pipes.saturating_sub(1) } else { pipes }
}

/// A table from its lines, divider second. Short rows get empty cells.
pub fn parse(lines: &[&str]) -> Table {
    let mut rows: Vec<Vec<String>> = lines.iter().enumerate().filter(|(ix, _)| *ix != 1).map(|(_, line)| cells(line)).collect();
    let mut aligns: Vec<Align> = lines
        .get(1)
        .map(|divider| cells(divider))
        .unwrap_or_default()
        .iter()
        .map(|cell| match (cell.starts_with(':'), cell.ends_with(':') && cell.len() > 1) {
            (true, true) => Align::Center,
            (true, false) => Align::Left,
            (false, true) => Align::Right,
            (false, false) => Align::None,
        })
        .collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0).max(aligns.len()).max(1);
    aligns.resize(columns, Align::None);
    for row in &mut rows {
        row.resize(columns, String::new());
    }
    Table { rows, aligns }
}

impl Table {
    pub fn columns(&self) -> usize {
        self.aligns.len()
    }

    pub fn empty_row(&self) -> Vec<String> {
        vec![String::new(); self.columns()]
    }

    pub fn insert_column(&mut self, at: usize) {
        self.aligns.insert(at, Align::None);
        for row in &mut self.rows {
            row.insert(at, String::new());
        }
    }

    pub fn remove_column(&mut self, at: usize) {
        self.aligns.remove(at);
        for row in &mut self.rows {
            row.remove(at);
        }
    }

    /// The table as markdown with its pipes lined up, and where each cell's text starts in it.
    pub fn write(&self) -> (String, Vec<Vec<usize>>) {
        let width = |cell: &str| cell.chars().count();
        let widths: Vec<usize> = (0..self.columns())
            .map(|column| self.rows.iter().map(|row| width(&row[column])).max().unwrap_or(0).max(3))
            .collect();
        let mut out = String::new();
        let mut starts = Vec::new();
        for (ix, row) in self.rows.iter().enumerate() {
            if ix == 1 {
                out.push_str(&self.divider(&widths));
            }
            let mut row_starts = Vec::new();
            out.push('|');
            for ((cell, align), column) in row.iter().zip(&self.aligns).zip(&widths) {
                let free = column - width(cell);
                let left = match align {
                    Align::Right => free,
                    Align::Center => free / 2,
                    _ => 0,
                };
                out.push(' ');
                out.push_str(&" ".repeat(left));
                row_starts.push(out.len());
                out.push_str(cell);
                out.push_str(&" ".repeat(free - left));
                out.push_str(" |");
            }
            out.push('\n');
            starts.push(row_starts);
        }
        if self.rows.len() == 1 {
            out.push_str(&self.divider(&widths));
        }
        out.pop();
        (out, starts)
    }

    fn divider(&self, widths: &[usize]) -> String {
        let mut line = String::from("|");
        for (align, width) in self.aligns.iter().zip(widths) {
            let dashes = |n: usize| "-".repeat(n);
            line.push(' ');
            line.push_str(&match align {
                Align::None => dashes(*width),
                Align::Left => format!(":{}", dashes(width - 1)),
                Align::Right => format!("{}:", dashes(width - 1)),
                Align::Center => format!(":{}:", dashes(width - 2)),
            });
            line.push_str(" |");
        }
        line.push('\n');
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_up_tables() {
        let table = parse(&["a | **num**", "|:-|--:|:-:", "| long | 1 | x \\| y |"]);
        assert_eq!(table.aligns, [Align::Left, Align::Right, Align::Center]);
        assert_eq!(table.rows, [vec!["a", "**num**", ""], vec!["long", "1", "x \\| y"]]);
        let (text, starts) = table.write();
        assert_eq!(text, "| a    | **num** |        |\n| :--- | ------: | :----: |\n| long |       1 | x \\| y |");
        assert_eq!(&text[starts[1][1]..starts[1][1] + 1], "1");
        assert_eq!(&text[starts[1][2]..starts[1][2] + 1], "x");
        assert_eq!(parse(&["| a |"]).write().0, "| a   |\n| --- |");
    }

    #[test]
    fn finds_the_cell_at_an_offset() {
        let line = "| a | b \\| c | d";
        assert_eq!([0, 2, 5, 11, 14].map(|at| cell_at(line, at)), [0, 0, 1, 1, 2]);
        assert_eq!(cell_at("a | b", 4), 1);
    }
}
