//! Just enough Markdown to read the tables of `THIRD_PARTY.md`.

/// One table row: cells by header, under a `## ` section heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The `## ` heading the table is under (without the `## `).
    pub section: String,
    /// 1-based line number of the row.
    pub line: usize,
    pub cells: Vec<(String, String)>,
}

impl Row {
    /// Cell under the first header that equals one of `names`
    /// (case-insensitive).
    pub fn get(&self, names: &[&str]) -> Option<&str> {
        self.cells
            .iter()
            .find(|(h, _)| names.iter().any(|n| h.eq_ignore_ascii_case(n)))
            .map(|(_, v)| v.as_str())
    }
}

fn split_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    t.split('|').map(|c| c.trim().to_owned()).collect()
}

fn is_separator(line: &str) -> bool {
    let cells = split_cells(line);
    !cells.is_empty()
        && cells
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')))
}

/// Every table row in the document, with its section.
pub fn tables(doc: &str) -> Vec<Row> {
    let lines: Vec<&str> = doc.lines().collect();
    let mut out = Vec::new();
    let mut section = String::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if let Some(h) = l.strip_prefix("## ") {
            section = h.trim().to_owned();
            i += 1;
            continue;
        }
        let is_table_start =
            l.trim_start().starts_with('|') && lines.get(i + 1).is_some_and(|n| is_separator(n));
        if !is_table_start {
            i += 1;
            continue;
        }
        let headers = split_cells(l);
        i += 2;
        while i < lines.len() && lines[i].trim_start().starts_with('|') {
            let cells = split_cells(lines[i]);
            out.push(Row {
                section: section.clone(),
                line: i + 1,
                cells: headers.iter().cloned().zip(cells).collect(),
            });
            i += 1;
        }
    }
    out
}

/// A cell without Markdown code marks, `=` pins or surrounding spaces.
pub fn plain(cell: &str) -> String {
    cell.replace('`', "")
        .trim()
        .trim_start_matches('=')
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_with_sections() {
        let doc = "# T\n## A\n\n| Crate | Version |\n|---|:-:|\n| `x` | =1.0 |\n| y | 2 |\ntext\n## B\n| k |\n|---|\n| v |\n| not a table |\n";
        let rows = tables(doc);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].section, "A");
        assert_eq!(rows[0].line, 6);
        assert_eq!(rows[0].get(&["crate"]), Some("`x`"));
        assert_eq!(plain(rows[0].get(&["version"]).unwrap()), "1.0");
        assert_eq!(rows[2].section, "B");
        assert_eq!(rows[2].get(&["k"]), Some("v"));
    }
}
