// @author kongweiguang

use std::sync::Arc;

use super::*;

#[test]
fn sort_key_matches_compare_cell_values_total_order() {
    let samples = [
        "", "   ", "\t", "-10", "-0.0", "0", "0.0", "2", "10", "1e3", "NaN", "inf", "alpha",
        "Alpha", "beta", "BETA", "中文", "é", "É", "a1", "A1",
    ];
    let keys: Vec<SortKey> = samples
        .iter()
        .map(|s| SortKey::from_cell((*s).to_owned()))
        .collect();
    for (i, left) in samples.iter().enumerate() {
        for (j, right) in samples.iter().enumerate() {
            assert_eq!(
                keys[i].cmp_key(&keys[j]),
                compare_cell_values(left, right),
                "mismatch for {left:?} vs {right:?}"
            );
        }
    }
}

#[test]
fn batched_column_sort_preserves_headers_blanks_overrides_and_directions() {
    let csv = "name,val\nzebra,10\nalpha,2\nBlank,\nALPHA,2\nneg,-5\nzero,-0.0\n";
    let mut model = TabularModel::new(b',');
    model
        .rebuild_from_bytes(Arc::<[u8]>::from(csv.as_bytes()))
        .expect("rebuild");
    assert_eq!(model.headers(), vec!["name", "val"]);

    model.set_sort(1, SortDirection::Ascending);
    let asc_vals: Vec<String> = (0..model.visible_row_count())
        .filter_map(|r| {
            let rec = model.record_at_display_row(r)?;
            model.cell_value(TabularCellCoord {
                record: Some(rec),
                column: 1,
            })
        })
        .collect();
    assert_eq!(asc_vals, vec!["-5", "-0.0", "2", "2", "10", ""]);

    model.set_sort(0, SortDirection::Descending);
    let desc_names: Vec<String> = (0..model.visible_row_count())
        .filter_map(|r| {
            let rec = model.record_at_display_row(r)?;
            model.cell_value(TabularCellCoord {
                record: Some(rec),
                column: 0,
            })
        })
        .collect();
    assert_eq!(
        desc_names,
        vec!["zero", "zebra", "neg", "Blank", "alpha", "ALPHA"]
    );

    // Cell override must participate in batched Schwartzian sort immediately.
    model.cell_overrides.insert(
        TabularCellCoord {
            record: Some(4),
            column: 1,
        },
        "999".to_owned(),
    );
    model.set_sort(1, SortDirection::Ascending);
    let last_rec = model
        .record_at_display_row(model.visible_row_count() - 2)
        .expect("second to last row before blank");
    assert_eq!(last_rec, 4);
}
