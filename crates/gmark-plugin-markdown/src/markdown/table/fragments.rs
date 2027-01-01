// @author kongweiguang

//! Scans and merges adjacent pipe-table fragment lines interrupted by blank lines in the source.

use super::{
    collect_root_table_candidate_region, parse_table_fragment_rows, parse_table_region,
    serialize_table_markdown_lines,
};

/// Scans the source for adjacent pipe-table fragments split by blank lines and merges them into one continuous GFM table.
#[must_use]
pub fn merge_markdown_table_fragments(source: &str) -> Option<String> {
    let lines: Vec<String> = source.lines().map(ToOwned::to_owned).collect();
    if lines.is_empty() {
        return None;
    }
    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());
    let mut idx = 0usize;
    let mut merged_any = false;

    while idx < lines.len() {
        let region_end = collect_root_table_candidate_region(&lines, idx);
        if region_end > idx
            && let Some(mut table) = parse_table_region(&lines[idx..region_end])
        {
            let mut end = region_end;
            let mut probe = end;
            let mut table_merged = false;
            while probe < lines.len() {
                while probe < lines.len() && lines[probe].trim().is_empty() {
                    probe += 1;
                }
                if probe >= lines.len() {
                    break;
                }
                let next_end = collect_root_table_candidate_region(&lines, probe);
                if next_end > probe
                    && let Some(next_table) = parse_table_region(&lines[probe..next_end])
                {
                    table.rows.push(next_table.header);
                    table.rows.extend(next_table.rows);
                    end = next_end;
                    probe = end;
                    table_merged = true;
                    merged_any = true;
                    continue;
                }
                let frag_start = probe;
                while probe < lines.len()
                    && (lines[probe].trim().starts_with('|') || lines[probe].trim().ends_with('|'))
                {
                    probe += 1;
                }
                if probe > frag_start
                    && let Some(rows) =
                        parse_table_fragment_rows(&lines[frag_start..probe], table.column_count())
                {
                    table.rows.extend(rows);
                    end = probe;
                    table_merged = true;
                    merged_any = true;
                    continue;
                }
                break;
            }
            if table_merged {
                out_lines.extend(serialize_table_markdown_lines(&table));
            } else {
                out_lines.extend_from_slice(&lines[idx..end]);
            }
            idx = end;
            continue;
        }
        out_lines.push(lines[idx].clone());
        idx += 1;
    }

    if !merged_any {
        return None;
    }
    let mut result = out_lines.join("\n");
    if source.ends_with('\n') {
        result.push('\n');
    }
    Some(result)
}
