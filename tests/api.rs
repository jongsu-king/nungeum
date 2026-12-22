use nungeum::api::{TOOLS, call};
use nungeum::mcp;
use serde_json::{Value, json};
use std::path::Path;

fn ok(tool: &str, v: Value) -> Value {
    call(tool, v, None, false).unwrap_or_else(|e| panic!("{tool}: {e}")).json
}
fn err(tool: &str, v: Value) -> nungeum::error::NgError {
    match call(tool, v, None, false) {
        Err(e) => e,
        Ok(r) => panic!("{tool} should fail but gave {}", r.json),
    }
}
fn codes(v: &Value) -> Vec<String> {
    v["diagnostics"].as_array().unwrap().iter().map(|d| d["code"].as_str().unwrap().to_string()).collect()
}
fn xy() -> Value {
    json!({"columns": {"x (s)": [1, 2, 3, 4, 5], "y (V)": [1.0, 4.0, 9.0, 16.0, 25.0]}})
}

#[test]
fn a_clean_figure_has_nothing_to_fix() {
    let r = ok("plot", json!({"data": xy(), "series": [{"x": "x", "y": "y"}]}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["panels"][0]["x"]["label"], "x (s)");
    assert_eq!(r["panels"][0]["series"][0]["points"], 5);
}

#[test]
fn every_series_type_draws() {
    let x: Vec<f64> = (1..40).map(|i| i as f64 / 4.0).collect();
    let y: Vec<f64> = x.iter().map(|v| 2.0 + v.sin()).collect();
    let lo: Vec<f64> = y.iter().map(|v| v - 0.3).collect();
    let hi: Vec<f64> = y.iter().map(|v| v + 0.3).collect();
    for scale in ["linear", "log"] {
        for kind in ["line", "scatter", "bar", "step", "area", "band", "histogram", "function"] {
            let s = match kind {
                "function" => json!({"type": kind, "expr": "1 + x", "range": [1, 9]}),
                "histogram" => json!({"type": kind, "x": y}),
                "band" => json!({"type": kind, "x": x, "ymin": lo, "ymax": hi}),
                _ => json!({"type": kind, "x": x, "y": y, "yerr": 0.1, "marker": "star"}),
            };
            let r = call("plot", json!({"x": {"label": "x", "scale": scale, "invert": true}, "y": {"label": "y", "scale": scale}, "series": [s]}), None, true)
                .unwrap_or_else(|e| panic!("{kind} {scale}: {e}"));
            assert_eq!(&r.image.unwrap()[1..4], b"PNG");
        }
    }
}

#[test]
fn typos_are_errors_with_a_suggestion() {
    let e = err("plot", json!({"series": [{"x": [1, 2], "y": [1, 2], "colour": "red"}]}));
    assert_eq!(e.code, "spec");
    assert!(e.hint.unwrap().contains("'color'"));
    let e = err("plot", json!({"data": xy(), "series": [{"x": "x", "y": "yy"}]}));
    assert_eq!(e.code, "column_not_found");
    assert_eq!(e.at.as_deref(), Some("series[0].y"));
}

#[test]
fn problems_a_reader_would_see_are_reported() {
    let r = ok("plot", json!({"x": "x", "y": "a very long axis label that cannot possibly fit on this small figure (arbitrary units)", "series": [{"x": [1, 2, 3], "y": [1, 2, 3]}]}));
    assert!(codes(&r).contains(&"text_off_page".into()), "{r}");
    let r = ok("plot", json!({"x": "x", "y": {"label": "y", "scale": "log"}, "series": [{"x": [1, 2, 3], "y": [0, 2, 30]}]}));
    assert!(codes(&r).contains(&"log_nonpositive".into()));
    let r = ok("plot", json!({"x": {"label": "x", "max": 2}, "y": "y", "series": [{"x": [5, 6], "y": [1, 2]}], "annotations": []}));
    assert!(codes(&r).contains(&"series_not_visible".into()), "{r}");
    let r = ok("plot", json!({"x": "x", "y": "y", "series": [{"x": [0, 1], "y": [0, 1]}], "annotations": [
        {"type": "text", "x": 0.2, "y": 0.6, "text": "one label"}, {"type": "text", "x": 0.21, "y": 0.6, "text": "two label"}]}));
    assert!(codes(&r).contains(&"text_overlap".into()));
}

#[test]
fn the_legend_makes_room_for_itself() {
    // Noise fills the panel, so no corner is free until the axis is extended.
    let x: Vec<f64> = (0..200).map(|i| i as f64).collect();
    let y: Vec<f64> = x.iter().map(|v| (v * 2.7).sin()).collect();
    let r = ok("plot", json!({"x": "x", "y": "y", "series": [{"x": x, "y": y, "label": "Signal"}]}));
    assert!(!codes(&r).contains(&"legend_on_data".into()), "{r}");
    assert!(r["panels"][0]["y"]["max"].as_f64().unwrap() > 1.2);
}

#[test]
fn inline_reference_points_sit_beside_a_dataset() {
    let r = ok("plot", json!({"data": xy(), "x": "x", "y": "y", "series": [{"x": "x", "y": "y", "label": "a"}, {"type": "scatter", "x": [2, 3], "y": [5, 6], "yerr": 0.5, "label": "b"}]}));
    assert_eq!(r["panels"][0]["series"][1]["points"], 2);
    // A length mismatch against named columns is still an error.
    assert_eq!(err("plot", json!({"data": xy(), "series": [{"x": "x", "y": [1, 2]}]})).at.as_deref(), Some("series[0].y"));
}

#[test]
fn analysis_tools() {
    let r = ok("integrate", json!({"data": {"columns": {"x": [0, 1, 2], "y": [0, 1, 0]}}, "ranges": [[0, 2], [0.5, 1.5]]}));
    assert_eq!(r["areas"][0]["area"], 1.0);
    assert_eq!(r["areas"][1]["area"], 0.75);
    let r = ok("fit", json!({"data": xy(), "model": "poly2", "predict": [6]}));
    assert!((r["predict"][0]["y"].as_f64().unwrap() - 36.0).abs() < 1e-6, "{r}");
    let r = ok("fit", json!({"data": xy(), "y": "root", "steps": [{"op": "compute", "expr": "sqrt(y)", "as": "root"}], "model": "linear"}));
    assert!((r["params"]["slope"]["value"].as_f64().unwrap() - 1.0).abs() < 1e-9);
    let r = ok("models", json!({"model": "gaussian + linear"}));
    assert_eq!(r["params"][0], "gaussian1_height");
}

#[test]
fn files_are_written_beside_the_request_and_sources_are_safe() {
    let dir = std::env::temp_dir().join(format!("nungeum-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("d.csv"), "x,y\n1,2\n2,3\n3,5\n4,4\n").unwrap();
    let base: Option<&Path> = Some(&dir);
    call("plot", json!({"data": "d.csv", "series": [{}], "output": ["sub/a.png", "a.pdf", "a.svg"]}), base, false).unwrap();
    let png = std::fs::read(dir.join("sub/a.png")).unwrap();
    // 85 mm at 300 dpi.
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 1004);
    assert!(png.windows(4).any(|w| w == b"pHYs"));
    assert!(std::fs::read(dir.join("a.pdf")).unwrap().starts_with(b"%PDF"));
    assert!(call("transform", json!({"data": "d.csv", "steps": [{"op": "sort"}], "output": "d.csv"}), base, false).is_err());
    assert!(call("plot", json!({"data": "d.csv", "series": [{}], "output": "a.jpg"}), base, false).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn mcp_conversation() {
    let ask = |m: &str, p: Value| mcp::handle(&json!({"jsonrpc": "2.0", "id": 1, "method": m, "params": p})).unwrap();
    assert_eq!(ask("initialize", json!({"protocolVersion": "2025-06-18"}))["result"]["protocolVersion"], "2025-06-18");
    assert!(mcp::handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
    let tools = ask("tools/list", json!({}));
    let list = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(list.len(), TOOLS.len());
    assert!(list.iter().all(|t| t["inputSchema"]["type"] == "object"));
    let r = ask("tools/call", json!({"name": "plot", "arguments": {"data": xy(), "series": [{"x": "x", "y": "y"}]}}));
    assert_eq!(r["result"]["content"][1]["mimeType"], "image/png");
    let r = ask("tools/call", json!({"name": "plot", "arguments": {"serie": []}}));
    assert_eq!(r["result"]["isError"], true);
    assert_eq!(ask("nope", json!({}))["error"]["code"], -32601);
}

/// The JSON examples in the guide are requests that parse: they fail on the missing files, not on a field.
#[test]
fn guide_examples_are_valid() {
    let mut n = 0;
    let mut buf = String::new();
    for line in nungeum::api::GUIDE.lines() {
        if buf.is_empty() && !line.starts_with('{') {
            continue;
        }
        buf.push_str(line);
        if let Ok(v) = serde_json::from_str::<Value>(&buf) {
            buf.clear();
            let tool = if v.get("series").is_some() { "plot" } else if v.get("data").is_some() { "fit" } else { continue };
            let e = err(tool, v);
            assert_eq!(e.code, "io", "{e}");
            n += 1;
        } else if line.contains('…') {
            buf.clear();
        }
    }
    assert!(n >= 3, "only {n} examples checked");
}

#[test]
fn gaps_and_mixed_sweeps_are_reported() {
    let x: Vec<f64> = (0..100).map(|i| if i < 50 { i as f64 } else { i as f64 + 200.0 }).collect();
    let r = ok("plot", json!({"x": "t", "y": "y", "series": [{"x": x, "y": x}]}));
    assert_eq!(codes(&r), ["gap_in_data"]);
    let log: Vec<f64> = (0..60).map(|i| 10f64.powf(i as f64 / 10.0)).collect();
    let r = ok("plot", json!({"x": {"label": "f", "scale": "log"}, "y": "y", "series": [{"x": log, "y": log}]}));
    assert!(codes(&r).is_empty(), "{r}");
    let r = ok("integrate", json!({"data": {"columns": {"x": [0, 1, 2, 1, 0], "y": [0, 1, 2, 1, 0]}}}));
    assert!(r["notes"][0].as_str().unwrap().contains("changes direction"));
}

#[test]
fn axes_that_both_start_at_zero_are_fine() {
    let r = ok("plot", json!({"x": {"label": "x", "min": 0, "max": 1.2}, "y": {"label": "y", "min": 0, "max": 25}, "series": [{"x": [0, 1], "y": [3, 20]}]}));
    assert_eq!(r["ok"], true, "{r}");
}

#[test]
fn spreadsheet_with_titles_and_two_samples() {
    let r = ok("inspect", json!({"data": "examples/jv.xlsx"}));
    assert_eq!(r["format"]["sheet"], "JV");
    assert_eq!(r["format"]["range"], "A4:D29");
    let names: Vec<&str> = r["columns"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Film A Voltage", "Film A J", "Film B Voltage", "Film B J"]);
    assert!(r["notes"].to_string().contains("Notes") && r["notes"].to_string().contains("Maximum"), "{r}");
    let r = ok("inspect", json!({"data": {"file": "examples/jv.xlsx", "sheet": 2, "range": "C4:D10"}}));
    assert_eq!((r["rows"].as_u64(), r["columns"][1]["name"].as_str()), (Some(6), Some("J")));
    let e = err("inspect", json!({"data": {"file": "examples/jv.xlsx", "sheet": "JB"}}));
    assert!(e.hint.as_deref().unwrap().contains("'JV'"), "{e:?}");
    let e = err("inspect", json!({"data": {"file": "examples/iv.csv", "range": "A1:B9"}}));
    assert_eq!(e.code, "spec");
}

#[test]
fn formulas_without_values_are_reported() {
    let r = ok("inspect", json!({"data": "tests/data/formulas.xlsx"}));
    assert!(r["notes"].to_string().contains("5 formula cell(s)"), "{r}");
}

#[test]
fn old_and_open_spreadsheet_formats() {
    for (f, kind) in [("dates.xls", "xls"), ("dates.ods", "ods")] {
        let r = ok("inspect", json!({"data": format!("tests/data/{f}")}));
        assert_eq!(r["format"]["type"], kind);
        assert_eq!(r["preview"]["head"][1], json!(["2026-12-22 10:00:10", 0.1, 1.33333, 10.0]), "{r}");
    }
}

fn map(extra: Value) -> Value {
    let mut v = json!({"x": "x", "y": "y", "z": "z", "series": [{"type": "heatmap", "x": [1, 2, 4], "y": [10, 20], "z": [[1, 2, 3], [4, null, -6]]}]});
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    v
}

#[test]
fn a_heatmap_reports_its_grid_and_extremes() {
    let r = ok("plot", map(json!({})));
    assert_eq!(r["ok"], true, "{r}");
    let p = &r["panels"][0];
    let s = &p["series"][0];
    assert_eq!((&s["grid"], &s["empty_cells"]), (&json!([3, 2]), &json!(1)));
    assert_eq!(s["highest"], json!({"x": 1.0, "y": 20.0, "z": 4.0}));
    assert_eq!(s["lowest"], json!({"x": 4.0, "y": 20.0, "z": -6.0}));
    // The axes end at the cell borders.
    assert_eq!((&p["x"]["min"], &p["x"]["max"], &p["y"]["max"]), (&json!(0.5), &json!(5.0), &json!(25.0)));
    let r = ok("plot", map(json!({"z": {"label": "z", "min": 0, "max": 3}})));
    assert_eq!(r["panels"][0]["series"][0]["cells_beyond_color_scale"], 2);
}

#[test]
fn two_sided_maps_are_centred_on_zero() {
    let mut v = map(json!({}));
    v["series"][0]["colormap"] = json!("coolwarm");
    let z = ok("plot", v)["panels"][0]["z"].clone();
    assert_eq!((&z["min"], &z["max"]), (&json!(-6.0), &json!(6.0)));
}

#[test]
fn heatmaps_from_long_and_wide_tables_agree() {
    let long = json!({"data": {"columns": {"a": [2, 1, 1, 2], "b": [5, 5, 6, 6], "c": [3, 1, 7, 9]}}, "series": [{"type": "heatmap"}]});
    let wide = json!({"data": {"columns": {"b": [5, 6], "1": [1, 7], "2": [3, 9]}}, "series": [{"type": "heatmap", "y": "b", "z": "*"}]});
    let (l, w) = (ok("plot", long), ok("plot", wide));
    for k in ["grid", "highest", "lowest", "x_extent", "y_extent"] {
        assert_eq!(l["panels"][0]["series"][0][k], w["panels"][0]["series"][0][k], "{k}");
    }
}

#[test]
fn heatmap_problems_are_reported() {
    let mut v = map(json!({}));
    v["series"][0]["opacity"] = json!(0.5);
    assert_eq!(err("plot", v).at.as_deref(), Some("series[0].opacity"));
    let e = err("plot", json!({"series": [{"x": [1, 2], "y": [1, 2]}], "z": "z"}));
    assert_eq!(e.at.as_deref(), Some("z"));
    let x: Vec<f64> = (0..50).map(|i| (i as f64 * 0.7).sin()).collect();
    let y: Vec<f64> = (0..50).map(|i| (i as f64 * 1.3).cos()).collect();
    let r = ok("plot", json!({"x": "x", "y": "y", "z": "z", "series": [{"type": "heatmap", "x": x, "y": y, "z": x}]}));
    assert!(codes(&r).contains(&"sparse_map".to_string()), "{r}");
    let r = ok("plot", map(json!({"annotations": [{"type": "text", "x": 1, "y": 10, "text": "A", "color": "yellow", "anchor": "center"}]})));
    assert!(codes(&r).contains(&"low_contrast".to_string()), "{r}");
}

fn two_decays(tau2: f64) -> Value {
    let x: Vec<f64> = (0..40).map(|i| i as f64).collect();
    let y = |a: f64, t: f64| -> Vec<f64> { x.iter().enumerate().map(|(i, x)| 0.5 + a * (-x / t).exp() + 0.01 * ((i * 7919 % 13) as f64 / 6.0 - 1.0)).collect() };
    json!({"data": {"columns": {"t": x, "A": y(1.0, 9.0), "B": y(3.0, tau2)}}, "x": "t", "model": "exp_decay", "shared": ["tau"], "datasets": [{"y": "A"}, {"y": "B", "label": "Second"}]})
}

#[test]
fn a_global_fit_shares_parameters() {
    let mut q = two_decays(9.0);
    q["predict"] = json!([0]);
    let r = ok("fit", q);
    assert!((r["shared"]["tau"]["value"].as_f64().unwrap() - 9.0).abs() < 0.1, "{r}");
    assert_eq!((&r["n_free"], &r["datasets"][1]["label"], &r["datasets"][0]["label"]), (&json!(5), &json!("Second"), &json!("A")));
    assert!(r["datasets"][0]["params"].get("tau").is_none());
    assert!((r["datasets"][1]["predict"][0]["y"].as_f64().unwrap() - 3.5).abs() < 0.05);
    assert!(r["warnings"].as_array().unwrap().is_empty(), "{r}");
    let r = ok("fit", two_decays(14.0));
    assert!(r["warnings"].to_string().contains("do not agree"), "{r}");
}

#[test]
fn global_fit_mistakes_are_explained() {
    let with = |k: &str, v: Value| {
        let mut q = two_decays(9.0);
        q[k] = v;
        err("fit", q)
    };
    assert_eq!(with("shared", json!(["tua"])).at.as_deref(), Some("shared[0]"));
    assert_eq!(with("shared", json!([])).at.as_deref(), Some("shared"));
    assert_eq!(with("datasets", json!([{"y": "A"}])).at.as_deref(), Some("datasets"));
    assert_eq!(with("datasets", json!([])).at.as_deref(), Some("shared"));
    assert_eq!(with("datasets", json!([{"y": "A"}, {"y": "Z"}])).at.as_deref(), Some("datasets[1].y"));
    assert_eq!(with("datasets", json!([{"y": "A"}, {"y": "B", "params": {"tau": 3}}])).at.as_deref(), Some("datasets[1]"));
    assert_eq!(err("fit", json!({"model": "linear"})).message, "missing field `data`");
}

fn hill(kind: &str, extra: Value) -> Value {
    let g: Vec<f64> = (0..15).map(|i| i as f64 - 7.0).collect();
    let z: Vec<Vec<f64>> = g.iter().map(|y| g.iter().map(|x| 50.0 - x * x - y * y).collect()).collect();
    let mut s = json!({"type": kind, "x": g, "y": g, "z": z});
    s.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    json!({"x": "x", "y": "y", "z": "z", "series": [s]})
}

#[test]
fn contours_are_reported() {
    let r = ok("plot", hill("contour", json!({"levels": [10, 34, 80], "level_labels": true})));
    let p = &r["panels"][0];
    assert_eq!(p["series"][0]["contours"], json!([{"level": 10.0, "lines": 1, "closed": 1}, {"level": 34.0, "lines": 1, "closed": 1}, {"level": 80.0, "lines": 0, "closed": 0}]));
    assert_eq!(codes(&r), ["level_not_reached"]);
    // The axes end at the outer points, not half a cell further.
    assert_eq!((&p["x"]["min"], &p["x"]["max"]), (&json!(-7.0), &json!(7.0)));
    let r = ok("plot", hill("heatmap", json!({"levels": 5})));
    assert!(r["ok"] == true && r["panels"][0]["series"][0]["contours"].as_array().unwrap().len() >= 4, "{r}");
}

#[test]
fn scattered_points_are_joined() {
    let x: Vec<f64> = (0..80).map(|i| (i as f64 * 0.618034).fract() * 50.0).collect();
    let y: Vec<f64> = (0..80).map(|i| (i as f64 * 0.754878).fract()).collect();
    let z: Vec<f64> = x.iter().zip(&y).map(|(x, y)| x + 10.0 * y).collect();
    let q = |kind: &str, extra: Value| {
        let mut s = json!({"type": kind, "x": x, "y": y, "z": z});
        s.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        ok("plot", json!({"x": "x", "y": "y", "z": "z", "series": [s]}))
    };
    let r = q("contour", json!({}));
    assert!(r["ok"] == true && r["panels"][0]["series"][0]["points"] == 80, "{r}");
    let r = q("heatmap", json!({"interpolate": [40, 30]}));
    assert!(r["ok"] == true && r["panels"][0]["series"][0]["grid"] == json!([40, 30]), "{r}");
    assert!(codes(&q("heatmap", json!({}))).contains(&"sparse_map".to_string()));
}

#[test]
fn contour_mistakes_are_explained() {
    let at = |kind: &str, extra: Value| err("plot", hill(kind, extra)).at;
    assert_eq!(at("contour", json!({"levels": "many"})).as_deref(), Some("series[0].levels"));
    assert_eq!(at("contour", json!({"show_values": true})).as_deref(), Some("series[0].show_values"));
    assert_eq!(at("contour", json!({"fill": "red"})).as_deref(), Some("series[0].fill"));
    assert_eq!(at("heatmap", json!({"level_labels": true})).as_deref(), Some("series[0].level_labels"));
    assert_eq!(at("heatmap", json!({"interpolate": 5})).as_deref(), Some("series[0].interpolate"));
    assert_eq!(at("line", json!({})).as_deref(), Some("series[0].z"));
}

#[test]
fn columns_made_by_steps_can_be_named() {
    let data = json!({"columns": {"T": [101, 99, 151, 149], "t": [1, 2, 1, 2], "v": [5, 6, 7, 8], "w": [1, 2, 3, 4]}});
    let round = json!([{"op": "compute", "expr": "round(T/50)*50", "as": "Temp", "unit": "°C"}, {"op": "compute", "expr": "v*2", "as": "v2"}]);
    // A map needs the rounded column to be a grid.
    let r = ok("plot", json!({"data": data, "z": "z", "series": [{"type": "heatmap", "x": "Temp", "y": "t", "z": "v2", "transform": round}]}));
    let s = &r["panels"][0]["series"][0];
    assert_eq!((&s["grid"], &s["highest"]), (&json!([2, 2]), &json!({"x": 150.0, "y": 2.0, "z": 16.0})));
    assert_eq!(r["panels"][0]["x"]["label"], "Temp (°C)");
    let r = ok("plot", json!({"data": data, "series": [{"type": "scatter", "x": "Temp", "y": "v2", "transform": round}]}));
    assert_eq!((&r["panels"][0]["x"]["label"], &r["panels"][0]["series"][0]["points"]), (&json!("Temp (°C)"), &json!(4)));

    // Later steps work on the new columns.
    let r = ok("integrate", json!({"data": {"columns": {"a": [0, 1, 2, 3], "b": [1, 1, 1, 1]}}, "x": "a10", "y": "b2", "steps": [
        {"op": "compute", "expr": "a*10", "as": "a10"}, {"op": "compute", "expr": "b+1", "as": "b2"}, {"op": "crop", "min": 10}, {"op": "scale", "factor": 3}]}));
    assert!(r.to_string().contains("120.0"), "{r}");
    // A name nobody makes is still an error, at its place.
    let e = err("plot", json!({"data": data, "series": [{"type": "scatter", "x": "Tmp", "y": "v2", "transform": round}]}));
    assert_eq!((e.code, e.at.as_deref()), ("column_not_found", Some("series[0].x")));
    assert_eq!(err("fit", json!({"data": data, "x": "T", "y": "vv", "model": "linear"})).at.as_deref(), Some("y"));
}

#[test]
fn contour_labels_stay_clear_of_other_lines() {
    // A steep step: the lines run a fraction of a point apart, except for the one at 10.
    let z: Vec<Vec<f64>> = (0..20).map(|j| (0..20).map(|_| if j < 10 { j as f64 * 0.1 } else { 9.0 + (j - 10) as f64 * 0.2 }).collect()).collect();
    let g: Vec<f64> = (0..20).map(|i| i as f64).collect();
    let r = ok("plot", json!({"x": "x", "y": "y", "z": "z", "series": [{"type": "contour", "x": g, "y": g, "z": z, "levels": [4, 4.2, 4.4, 10], "level_labels": true}]}));
    let d = &r["diagnostics"][0];
    assert_eq!((&d["code"], &d["level"], r["diagnostics"].as_array().unwrap().len()), (&json!("no_room_for_labels"), &json!("info"), 1), "{r}");
    assert!(d["message"].as_str().unwrap().contains("at 4, 4.2, 4.4;"), "{d}");
    assert_eq!(r["ok"], true);
}
