//! A chart's data as blocks on the sheet, and `chart.setValuesRange`, which dragging a corner of a
//! selected chart's values outline runs (#4389, #4390).

use gridcraft_core::RangeRef;
use gridcraft_model::{Chart, Color};
use serde_json::json;

use super::s;
use crate::Session;
use crate::chart_data::{ChartData, chart_data};

fn r(a: &str) -> RangeRef {
    RangeRef::parse(a).unwrap()
}

fn chart(s: &Session) -> Chart {
    s.doc().unwrap().wb.active().unwrap().charts[0].clone()
}

fn data(s: &Session) -> Option<ChartData> {
    chart_data(&s.doc().unwrap().wb, 0, &chart(s))
}

/// Points each plotted series has, as the chart resolves them.
fn points(s: &Session) -> Vec<usize> {
    gridcraft_chart::resolve(&s.doc().unwrap().wb, 0, &chart(s)).series.iter().map(|se| se.values.len()).collect()
}

/// 10..80 down A1:A8, charted from A1:A5 only.
fn single_column() -> Session {
    let mut s = s();
    let values: Vec<_> = (1..=8).map(|i| json!([i * 10])).collect();
    s.execute("range.setValues", json!({"range": "A1", "values": values})).unwrap();
    s.execute("selection.set", json!({"range": "A1:A5"})).unwrap();
    s.execute("insert.chart", json!({"type": "column"})).unwrap();
    s
}

/// Region names across row 1, quarters down column A, charted from A1:C4.
fn table() -> Session {
    let mut s = s();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["", "North", "South", "East"],
            ["Q1", 10, 15, 12],
            ["Q2", 20, 25, 22],
            ["Q3", 30, 35, 32],
            ["Q4", 40, 45, 42],
            ["Q5", 50, 55, 52],
        ]}),
    )
    .unwrap();
    s.execute("selection.set", json!({"range": "A1:C4"})).unwrap();
    s.execute("insert.chart", json!({"type": "column"})).unwrap();
    s
}

#[test]
fn a_plain_column_chart_is_one_values_block() {
    let s = single_column();
    assert_eq!(data(&s), Some(ChartData { sheet: 0, values: r("A1:A5"), by_rows: false, categories: None, names: None }));
}

#[test]
fn a_table_chart_has_names_categories_and_values_blocks() {
    let s = table();
    assert_eq!(data(&s), Some(ChartData { sheet: 0, values: r("B2:C4"), by_rows: false, categories: Some(r("A2:A4")), names: Some(r("B1:C1")) }));
}

#[test]
fn dragging_the_values_down_plots_the_new_rows_and_undo_puts_them_back() {
    let mut s = single_column();
    assert_eq!(points(&s), [5]);
    let out = s.execute("chart.setValuesRange", json!({"range": "A1:A8"})).unwrap();
    assert_eq!(out["values"], "Sheet1!A1:A8");
    assert_eq!(chart(&s).series[0].values, "Sheet1!$A$1:$A$8");
    assert_eq!(points(&s), [8]);
    assert_eq!(data(&s).unwrap().values, r("A1:A8"));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(points(&s), [5]);
    assert_eq!(chart(&s).series[0].values, "Sheet1!$A$1:$A$5");
}

#[test]
fn a_wider_block_adds_series_and_existing_series_keep_their_formatting() {
    let mut s = table();
    s.execute("chart.formatSelection", json!({"series": 1, "color": "#C00000"})).unwrap();
    let south = chart(&s).series[1].color;
    assert!(south.is_some());
    s.execute("chart.setValuesRange", json!({"range": "B2:D6"})).unwrap();
    let c = chart(&s);
    assert_eq!(c.series.len(), 3);
    assert_eq!(c.series[1].color, south, "South keeps its colour");
    assert_eq!(c.series[2].color, None::<Color>, "the new series takes the automatic colour");
    let names: Vec<_> = c.series.iter().map(|se| se.name.clone().unwrap()).collect();
    assert_eq!(names, ["Sheet1!$B$1", "Sheet1!$C$1", "Sheet1!$D$1"], "names follow along the header row");
    assert!(c.series.iter().all(|se| se.categories.as_deref() == Some("Sheet1!$A$2:$A$6")), "labels span the new points");
    assert_eq!(c.series[2].values, "Sheet1!$D$2:$D$6");
    assert_eq!(c.source.as_deref(), Some("Sheet1!A1:D6"), "Switch Row/Column sees the moved blocks");
    assert_eq!(points(&s), [5, 5, 5]);
    assert_eq!(data(&s), Some(ChartData { sheet: 0, values: r("B2:D6"), by_rows: false, categories: Some(r("A2:A6")), names: Some(r("B1:D1")) }));
    // A narrower block drops the last series.
    s.execute("chart.setValuesRange", json!({"range": "B2:B3"})).unwrap();
    let c = chart(&s);
    assert_eq!(c.series.len(), 1);
    assert_eq!(c.series[0].categories.as_deref(), Some("Sheet1!$A$2:$A$3"));
    s.execute("chart.switchRowColumn", json!({})).unwrap();
}

#[test]
fn series_in_rows_grow_across_the_columns() {
    let mut s = s();
    s.execute("range.setValues", json!({"range": "A1", "values": [[1, 2, 3, 4, 5, 6, 7], [7, 6, 5, 4, 3, 2, 1]]})).unwrap();
    s.execute("selection.set", json!({"range": "A1:E2"})).unwrap();
    s.execute("insert.chart", json!({"type": "line"})).unwrap();
    assert_eq!(data(&s).map(|d| (d.values, d.by_rows)), Some((r("A1:E2"), true)));
    s.execute("chart.setValuesRange", json!({"range": "A1:G2"})).unwrap();
    assert_eq!(points(&s), [7, 7]);
    assert_eq!(chart(&s).series[1].values, "Sheet1!$A$2:$G$2");
}

/// Changes the first chart on the first sheet in place, as a file can leave it.
fn edit_chart(s: &mut Session, f: impl FnOnce(&mut Chart)) {
    let wb = std::sync::Arc::make_mut(&mut s.doc_mut().unwrap().wb);
    f(&mut wb.sheet_mut(0).unwrap().charts[0]);
}

#[test]
fn category_labels_written_with_and_without_equals_are_one_block() {
    let mut s = table();
    edit_chart(&mut s, |c| c.series[1].categories = Some("=Sheet1!$A$2:$A$4".into()));
    assert_eq!(data(&s).unwrap().categories, Some(r("A2:A4")));
    s.execute("chart.setValuesRange", json!({"range": "B2:C6"})).unwrap();
    assert!(chart(&s).series.iter().all(|se| se.categories.as_deref() == Some("Sheet1!$A$2:$A$6")), "both series' labels follow");
}

#[test]
fn series_read_in_rows_stay_resizable_after_shrinking_to_one_cell_each() {
    let mut s = s();
    s.execute("range.setValues", json!({"range": "A1", "values": [[1, 2, 3, 4, 5], [5, 4, 3, 2, 1]]})).unwrap();
    s.execute("selection.set", json!({"range": "A1:E2"})).unwrap();
    s.execute("insert.chart", json!({"type": "line"})).unwrap();
    // A file can carry series in rows without saying so; the layout is read from the series.
    edit_chart(&mut s, |c| c.by_rows = false);
    assert_eq!(data(&s).map(|d| d.by_rows), Some(true));
    s.execute("chart.setValuesRange", json!({"range": "A1:A2"})).unwrap();
    assert!(chart(&s).by_rows);
    assert_eq!(data(&s).map(|d| (d.values, d.by_rows)), Some((r("A1:A2"), true)), "still one block, still in rows");
    s.execute("chart.setValuesRange", json!({"range": "A1:C2"})).unwrap();
    assert_eq!(points(&s), [3, 3]);
}

#[test]
fn set_values_range_refuses_what_it_cannot_do() {
    let mut s = table();
    let before = chart(&s);
    for (params, why) in [
        (json!({}), "missing `range`"),
        (json!({"range": "not a range"}), "not a range"),
        (json!({"range": "A1:Z100000"}), "too large"),
        (json!({"range": "A1:JA2"}), "too large"),
        (json!({"range": "Sheet2!B2:C4"}), ""),
        (json!({"chart": 999, "range": "B2:C4"}), "chart"),
    ] {
        let err = s.execute("chart.setValuesRange", params.clone()).unwrap_err();
        assert!(err.to_string().contains(why), "{params}: {err}");
        assert_eq!(chart(&s), before, "{params} left the chart as it was");
    }
    // Series with a gap between them are not one block.
    s.execute("selection.set", json!({"range": "A1:D4"})).unwrap();
    s.execute("chart.selectData", json!({"range": "A1:D4"})).unwrap();
    s.execute("chart.selectData", json!({"removeSeries": [1]})).unwrap();
    assert_eq!(data(&s), None);
    let err = s.execute("chart.setValuesRange", json!({"range": "B2:C4"})).unwrap_err();
    assert!(err.to_string().contains("not one block"), "{err}");
}

#[test]
fn new_charts_default_to_colorful_theme_palette() {
    // Regular multi-series chart (Line with Markers).
    let mut sess = s();
    sess.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Date", "Harsh Accel", "Harsh Brake", "Cornering", "Seatbelt"],
            ["Day 1", 132, 161, 133, 150],
            ["Day 2", 172, 179, 157, 233],
            ["Day 3", 159, 233, 181, 195],
            ["Day 4", 219, 252, 167, 271],
            ["Day 5", 210, 190, 163, 249],
        ]}),
    )
    .unwrap();
    sess.execute("selection.set", json!({"range": "A1:E6"})).unwrap();
    sess.execute("insert.chart", json!({"type": "line", "subtype": "markers"})).unwrap();
    let d = sess.doc().unwrap();
    let ch = &d.wb.active().unwrap().charts[0];
    assert_eq!(ch.style, 2);
    let resolved = gridcraft_chart::resolve(&d.wb, 0, ch);
    let expected: Vec<_> = (0..4).map(|i| gridcraft_chart::series_color(&d.wb.theme, i)).collect();
    let actual: Vec<_> = resolved.series.iter().map(|se| se.color).collect();
    assert_eq!(actual, expected, "new chart series should use distinct theme accent colours");
    assert!(actual.iter().all(|&[r, g, b, _]| !(r == g && g == b)), "default colours must not be grayscale");

    // PivotChart inserted from inside a PivotTable.
    let mut ps = s();
    ps.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Date", "Metric", "Count"],
            ["Nov 22", "Accel", 132],
            ["Nov 22", "Brake", 161],
            ["Nov 22", "Corner", 133],
            ["Nov 23", "Accel", 172],
            ["Nov 23", "Brake", 179],
            ["Nov 23", "Corner", 157],
        ]}),
    )
    .unwrap();
    ps.execute("insert.pivotTable", json!({"range": "A1:C7", "rows": ["Date"], "columns": ["Metric"], "values": ["Count"]})).unwrap();
    let anchor = ps.doc().unwrap().wb.active().unwrap().pivots[0].anchor.a1();
    ps.execute("selection.set", json!({"range": anchor})).unwrap();
    ps.execute("insert.chart", json!({"type": "line", "subtype": "markers"})).unwrap();
    let pd = ps.doc().unwrap();
    let psi = pd.wb.active_sheet();
    let pch = &pd.wb.sheet(psi).unwrap().charts[0];
    assert_eq!(pch.style, 2);
    let presolved = gridcraft_chart::resolve(&pd.wb, psi, pch);
    let pexpected: Vec<_> = (0..presolved.series.len()).map(|i| gridcraft_chart::series_color(&pd.wb.theme, i)).collect();
    let pactual: Vec<_> = presolved.series.iter().map(|se| se.color).collect();
    assert_eq!(pactual, pexpected, "new PivotChart series should use distinct theme accent colours");

    // Forecast Sheet chart.
    let mut fs = s();
    let mut rows = vec![json!(["Period", "Value"])];
    for i in 1..=12 {
        rows.push(json!([i, 100 + i * 5]));
    }
    fs.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    fs.execute("data.forecastSheet", json!({"range": "A1:B13", "periods": 3})).unwrap();
    let fd = fs.doc().unwrap();
    let fsi = fd.wb.active_sheet();
    let fch = &fd.wb.sheet(fsi).unwrap().charts[0];
    assert_eq!(fch.style, 2);
    let fresolved = gridcraft_chart::resolve(&fd.wb, fsi, fch);
    let fexpected: Vec<_> = (0..fresolved.series.len()).map(|i| gridcraft_chart::series_color(&fd.wb.theme, i)).collect();
    let factual: Vec<_> = fresolved.series.iter().map(|se| se.color).collect();
    assert_eq!(factual, fexpected, "forecast chart series should use distinct theme accent colours");
}

#[test]
fn change_colors_colorful_switches_monochrome_styles_to_colorful_palette() {
    let mut sess = table();
    for monochrome_style in [1u32, 9u32] {
        edit_chart(&mut sess, |c| {
            c.style = monochrome_style;
            for se in &mut c.series {
                se.color = None;
            }
        });
        let before = {
            let d = sess.doc().unwrap();
            gridcraft_chart::resolve(&d.wb, 0, &d.wb.active().unwrap().charts[0])
        };
        assert!(
            before.series.iter().all(|se| se.color[0] == se.color[1] && se.color[1] == se.color[2]),
            "precondition: style {monochrome_style} resolves grayscale"
        );

        sess.execute("chart.changeColors", json!({"palette": "colorful"})).unwrap();
        let d = sess.doc().unwrap();
        let ch = &d.wb.active().unwrap().charts[0];
        assert_eq!(ch.style, 2, "colorful palette should leave monochrome style {monochrome_style}");
        assert!(ch.series.iter().all(|se| se.color.is_none()));
        let after = gridcraft_chart::resolve(&d.wb, 0, ch);
        let expected: Vec<_> = (0..after.series.len()).map(|i| gridcraft_chart::series_color(&d.wb.theme, i)).collect();
        let actual: Vec<_> = after.series.iter().map(|se| se.color).collect();
        assert_eq!(actual, expected, "colorful palette should restore theme accent series colours");
        assert_eq!(after.palette, gridcraft_chart::default_palette(&d.wb.theme, after.palette.len()), "point palette should also be colorful");

        // Undo restores the previous monochrome style.
        sess.execute("edit.undo", json!({})).unwrap();
        assert_eq!(chart(&sess).style, monochrome_style);
    }

    // Switching to monochrome / accent1 and back to colorful restores distinct theme accents.
    sess.execute("chart.changeColors", json!({"palette": "monochrome"})).unwrap();
    assert!(chart(&sess).series.iter().all(|se| se.color.is_some()));
    sess.execute("chart.changeColors", json!({"palette": "colorful"})).unwrap();
    let d = sess.doc().unwrap();
    let ch = &d.wb.active().unwrap().charts[0];
    assert_eq!(ch.style, 2);
    let resolved = gridcraft_chart::resolve(&d.wb, 0, ch);
    let expected: Vec<_> = (0..resolved.series.len()).map(|i| gridcraft_chart::series_color(&d.wb.theme, i)).collect();
    let actual: Vec<_> = resolved.series.iter().map(|se| se.color).collect();
    assert_eq!(actual, expected);
}
