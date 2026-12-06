use super::{
    Json, PivotBaseField, PivotBaseItem, PivotDateGroup, PivotFunc, PivotLayout, PivotShowAs, PivotSort, PivotTable, Result, bad, u32_param,
};

pub(super) fn area_param(cmd: &str, v: Option<&str>) -> Result<&'static str> {
    match v.map(str::to_ascii_lowercase) {
        Some(a) if a == "rows" || a == "row" => Ok("rows"),
        Some(a) if a == "columns" || a == "column" || a == "cols" => Ok("columns"),
        Some(a) if a == "values" || a == "value" || a == "data" => Ok("values"),
        Some(a) if a == "filters" || a == "filter" => Ok("filters"),
        Some(a) => Err(bad(cmd, format!("unknown area `{a}` (rows|columns|values|filters)"))),
        None => Err(bad(cmd, "missing `area` (rows|columns|values|filters)")),
    }
}

pub(super) fn func_param(v: Option<&str>) -> Option<PivotFunc> {
    Some(match v?.to_ascii_lowercase().as_str() {
        "sum" => PivotFunc::Sum,
        "count" | "counta" => PivotFunc::Count,
        "average" | "avg" | "mean" => PivotFunc::Average,
        "max" => PivotFunc::Max,
        "min" => PivotFunc::Min,
        "product" => PivotFunc::Product,
        "countnumbers" | "countnums" | "count numbers" => PivotFunc::CountNumbers,
        "distinctcount" | "distinct count" | "distinct" => PivotFunc::DistinctCount,
        "stddev" => PivotFunc::StdDev,
        "stddevp" => PivotFunc::StdDevP,
        "var" => PivotFunc::Var,
        "varp" => PivotFunc::VarP,
        _ => return None,
    })
}

pub(super) fn func_name(f: PivotFunc) -> &'static str {
    match f {
        PivotFunc::Sum => "sum",
        PivotFunc::Count => "count",
        PivotFunc::Average => "average",
        PivotFunc::Max => "max",
        PivotFunc::Min => "min",
        PivotFunc::Product => "product",
        PivotFunc::CountNumbers => "countNumbers",
        PivotFunc::DistinctCount => "distinctCount",
        PivotFunc::StdDev => "stdDev",
        PivotFunc::StdDevP => "stdDevP",
        PivotFunc::Var => "var",
        PivotFunc::VarP => "varP",
    }
}

pub(super) fn show_as_param(v: &str) -> Option<PivotShowAs> {
    Some(match v.to_ascii_lowercase().as_str() {
        "normal" | "none" | "nocalculation" => PivotShowAs::Normal,
        "percentofgrandtotal" | "percentoftotal" => PivotShowAs::PercentOfGrandTotal,
        "percentofcolumntotal" | "percentofcol" => PivotShowAs::PercentOfColumnTotal,
        "percentofrowtotal" | "percentofrow" => PivotShowAs::PercentOfRowTotal,
        "percentofparentrowtotal" | "percentofparentrow" => PivotShowAs::PercentOfParentRowTotal,
        "percentofparentcolumntotal" | "percentofparentcol" => PivotShowAs::PercentOfParentColumnTotal,
        "percentofparenttotal" | "percentofparent" => PivotShowAs::PercentOfParentTotal,
        "differencefrom" | "difference" => PivotShowAs::DifferenceFrom,
        "percentdifferencefrom" | "percentdiff" => PivotShowAs::PercentDifferenceFrom,
        "percentof" | "percent" => PivotShowAs::PercentOf,
        "runningtotal" | "runtotal" => PivotShowAs::RunningTotal,
        "percentrunningtotal" | "percentofrunningtotal" => PivotShowAs::PercentRunningTotal,
        "ranksmallesttolargest" | "rankascending" | "rankasc" => PivotShowAs::RankSmallestToLargest,
        "rank" | "ranklargesttosmallest" | "rankdescending" | "rankdesc" => PivotShowAs::Rank,
        "index" => PivotShowAs::Index,
        _ => return None,
    })
}

pub(super) fn show_as_name(v: PivotShowAs) -> &'static str {
    match v {
        PivotShowAs::Normal => "normal",
        PivotShowAs::PercentOfGrandTotal => "percentOfGrandTotal",
        PivotShowAs::PercentOfColumnTotal => "percentOfColumnTotal",
        PivotShowAs::PercentOfRowTotal => "percentOfRowTotal",
        PivotShowAs::PercentOfParentRowTotal => "percentOfParentRowTotal",
        PivotShowAs::PercentOfParentColumnTotal => "percentOfParentColumnTotal",
        PivotShowAs::PercentOfParentTotal => "percentOfParentTotal",
        PivotShowAs::DifferenceFrom => "differenceFrom",
        PivotShowAs::PercentDifferenceFrom => "percentDifferenceFrom",
        PivotShowAs::PercentOf => "percentOf",
        PivotShowAs::RunningTotal => "runningTotal",
        PivotShowAs::PercentRunningTotal => "percentRunningTotal",
        PivotShowAs::RankSmallestToLargest => "rankSmallestToLargest",
        PivotShowAs::Rank => "rank",
        PivotShowAs::Index => "index",
    }
}

pub(super) fn base_item_param(v: &str) -> PivotBaseItem {
    match v.trim().to_ascii_lowercase().as_str() {
        "(previous)" => PivotBaseItem::Previous,
        "(next)" => PivotBaseItem::Next,
        _ => PivotBaseItem::Item(v.to_string()),
    }
}

pub(super) fn base_field_param(cmd: &str, pt: &PivotTable, src_headers: &[String], v: &Json) -> Result<Option<PivotBaseField>> {
    let axis = || pt.rows.iter().chain(pt.columns.iter());
    let to_bf = |f: &gridcraft_model::PivotField| -> PivotBaseField {
        let shares_col_and_dg = axis().filter(|o| o.source_col.eq_ignore_ascii_case(&f.source_col) && o.date_group == f.date_group).count() > 1;
        let source_col = if f.date_group == PivotDateGroup::None && shares_col_and_dg && f.caption.is_some() {
            f.header().to_string()
        } else {
            f.source_col.clone()
        };
        PivotBaseField { source_col, date_group: f.date_group }
    };
    match v {
        Json::Null => Ok(None),
        Json::String(s) => {
            let name = s.trim();
            if name.is_empty() {
                return Ok(None);
            }
            if let Some(f) = axis()
                .find(|f| f.header().eq_ignore_ascii_case(name) && f.date_group == PivotDateGroup::None)
                .or_else(|| axis().find(|f| f.header().eq_ignore_ascii_case(name)))
                .or_else(|| axis().find(|f| f.source_col.eq_ignore_ascii_case(name) && f.date_group == PivotDateGroup::None))
                .or_else(|| axis().find(|f| f.source_col.eq_ignore_ascii_case(name)))
            {
                return Ok(Some(to_bf(f)));
            }
            let source_col = src_headers.iter().find(|h| h.eq_ignore_ascii_case(name)).cloned().unwrap_or_else(|| name.to_string());
            Ok(Some(PivotBaseField { source_col, date_group: PivotDateGroup::None }))
        }
        Json::Object(o) => {
            let raw = o
                .get("field")
                .or_else(|| o.get("source_col"))
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| bad(cmd, "`baseField` object requires `field`"))?;
            let date_group = match o.get("dateGroup").or_else(|| o.get("date_group")).or_else(|| o.get("group")) {
                None | Some(Json::Null) => PivotDateGroup::None,
                Some(Json::String(dg)) => group_param(Some(dg)).ok_or_else(|| bad(cmd, format!("unknown dateGroup `{dg}`")))?,
                Some(_) => return Err(bad(cmd, "`baseField.dateGroup` must be a string")),
            };
            let source_col = axis()
                .find(|f| f.source_col.eq_ignore_ascii_case(raw))
                .map(|f| f.source_col.clone())
                .or_else(|| src_headers.iter().find(|h| h.eq_ignore_ascii_case(raw)).cloned())
                .unwrap_or_else(|| raw.to_string());
            Ok(Some(PivotBaseField { source_col, date_group }))
        }
        _ => Err(bad(cmd, "`baseField` is a field name, object, or null")),
    }
}

pub(super) fn base_item_name(v: &PivotBaseItem) -> &str {
    match v {
        PivotBaseItem::Previous => "(previous)",
        PivotBaseItem::Next => "(next)",
        PivotBaseItem::Item(label) => label.as_str(),
    }
}

pub(super) fn date_group_caption(g: PivotDateGroup) -> &'static str {
    match g {
        PivotDateGroup::Years => "Years",
        PivotDateGroup::Quarters => "Quarters",
        PivotDateGroup::Months => "Months",
        PivotDateGroup::Days => "Days",
        PivotDateGroup::None => "",
    }
}

pub(super) fn layout_name(l: PivotLayout) -> &'static str {
    match l {
        PivotLayout::Compact => "compact",
        PivotLayout::Outline => "outline",
        PivotLayout::Tabular => "tabular",
    }
}

pub(super) fn group_name(g: PivotDateGroup) -> &'static str {
    match g {
        PivotDateGroup::None => "none",
        PivotDateGroup::Years => "years",
        PivotDateGroup::Quarters => "quarters",
        PivotDateGroup::Months => "months",
        PivotDateGroup::Days => "days",
    }
}

pub(super) fn sort_name(o: PivotSort) -> &'static str {
    match o {
        PivotSort::Asc => "asc",
        PivotSort::Desc => "desc",
        PivotSort::None => "none",
    }
}

// ---------------------------------------------------------------- field commands

pub(super) fn position_param(p: &Json) -> Option<usize> {
    u32_param(p, "position").map(|v| v as usize)
}

pub(super) fn group_param(v: Option<&str>) -> Option<PivotDateGroup> {
    Some(match v?.to_ascii_lowercase().as_str() {
        "years" | "year" => PivotDateGroup::Years,
        "quarters" | "quarter" => PivotDateGroup::Quarters,
        "months" | "month" => PivotDateGroup::Months,
        "days" | "day" => PivotDateGroup::Days,
        "none" | "ungroup" => PivotDateGroup::None,
        _ => return None,
    })
}

/// Parses one or more date grouping levels (`"years"` or `["years", "quarters", "months"]`),
/// deduplicated and ordered coarsest-first (`Years`, `Quarters`, `Months`, `Days`).
pub(super) fn date_groups_param(v: &Json) -> Option<Vec<PivotDateGroup>> {
    match v {
        Json::String(s) => {
            let g = group_param(Some(s))?;
            Some(vec![g])
        }
        Json::Array(arr) if !arr.is_empty() => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let g = group_param(item.as_str())?;
                if g == PivotDateGroup::None {
                    return None;
                }
                if !out.contains(&g) {
                    out.push(g);
                }
            }
            out.sort_by_key(|a| std::cmp::Reverse(a.coarseness()));
            Some(out)
        }
        _ => None,
    }
}
