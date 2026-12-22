//! The figure request. One JSON object describes a whole figure; every field
//! except the series' data is optional and has a publication-ready default.
//!
//! Unknown fields are errors, not ignored: a misspelt option should fail
//! loudly with the list of valid names, because the caller may not look at
//! the picture.

use crate::ops::Step;
use schemars::JsonSchema;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::fmt;
use std::marker::PhantomData;

/// A value that can also be written in a short form: an axis as just its
/// label (`"x": "Voltage (V)"`), a legend as a position or `false`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(transparent)]
pub struct Short<T>(pub T);

pub trait Shorthand: Sized {
    const EXPECTING: &'static str;
    fn from_str(s: &str) -> Self;
    fn from_bool(_b: bool) -> Option<Self> {
        None
    }
}

impl<'de, T: Deserialize<'de> + Shorthand> Deserialize<'de> for Short<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de> + Shorthand> Visitor<'de> for V<T> {
            type Value = Short<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str(T::EXPECTING)
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
                Ok(Short(T::from_str(s)))
            }
            fn visit_bool<E: de::Error>(self, b: bool) -> Result<Self::Value, E> {
                T::from_bool(b).map(Short).ok_or_else(|| E::invalid_type(de::Unexpected::Bool(b), &self))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Short)
            }
        }
        d.deserialize_any(V(PhantomData))
    }
}

impl<T: JsonSchema> JsonSchema for Short<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        format!("{}OrShorthand", T::schema_name()).into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let inner = generator.subschema_for::<T>();
        schemars::json_schema!({ "anyOf": [ { "type": ["string", "boolean"], "description": "short form" }, inner ] })
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    #[default]
    Mm,
    Cm,
    In,
    Pt,
    Px,
}

impl Unit {
    /// Points per unit (px at 96 per inch).
    pub fn to_pt(self) -> f64 {
        match self {
            Unit::Mm => 72.0 / 25.4,
            Unit::Cm => 72.0 / 2.54,
            Unit::In => 72.0,
            Unit::Pt => 1.0,
            Unit::Px => 0.75,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Scale {
    #[default]
    Linear,
    Log,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TickDir {
    #[default]
    In,
    Out,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Frame {
    /// Lines on all four sides.
    #[default]
    Box,
    /// Left and bottom axes only.
    Open,
}

/// Look of the whole figure. A `preset` fills these in; anything set here wins.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StyleSpec {
    /// Font family. Default "Helvetica" with Arial and sans-serif fallbacks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Base font size in points (tick labels; axis labels are slightly larger).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    /// Default line width of data series, in points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_width: Option<f64>,
    /// Default marker diameter in points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker_size: Option<f64>,
    /// Width of axis lines and ticks, in points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis_width: Option<f64>,
    /// Length of major ticks in points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_direction: Option<TickDir>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    /// Repeat the ticks on the top and right sides (box frame only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror_ticks: Option<bool>,
    /// Minor ticks on every axis unless the axis says otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minor_ticks: Option<bool>,
    /// Grid lines at the major ticks of every axis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<bool>,
    /// Series colors: a palette name (`default`, `okabe-ito`, `tol-bright`,
    /// `tol-muted`, `classic`, `grayscale`, or a sequential map: `viridis`,
    /// `plasma`, `inferno`, `coolwarm`) or a list of colors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<Value>,
    /// Background color; `"none"` for transparent. Default white.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

/// One axis. Short form: just the label, `"x": "Voltage (V)"`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AxisSpec {
    /// Axis title. Markup: `_{sub}`, `^{sup}`, `\alpha`, `\AA`, `\degree`; see the guide.
    /// Default: the column name and unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<Scale>,
    /// Spacing of the major ticks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_step: Option<f64>,
    /// Explicit major tick positions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticks: Option<Vec<f64>>,
    /// Labels for `ticks` (same length).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_labels: Option<Vec<String>>,
    /// Number of minor ticks between two major ticks; 0 for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minor: Option<usize>,
    /// Tick label format: `".2f"` (fixed decimals), `".1e"` (scientific), `"%"` (percent). Default: automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Run the axis from high to low.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<bool>,
    /// Color scale `z` with `"scale": "log"` only: what to do with values at or below zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonpositive: Option<NonPositive>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NonPositive {
    /// Leave them without color.
    Blank,
    /// Give them the lowest color.
    Lowest,
}

impl Shorthand for AxisSpec {
    const EXPECTING: &'static str = "an axis label (string) or an axis object";
    fn from_str(s: &str) -> Self {
        AxisSpec { label: Some(s.to_string()), ..Default::default() }
    }
}

/// Values for a series: a column name, inline numbers, or one number.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(untagged, expecting = "a column name, an array of values, or a number")]
pub enum ColRef {
    /// Name of a column in the series' dataset.
    Name(String),
    /// The same value for every point (useful for `yerr`).
    Value(f64),
    /// Inline values; `null` is a missing value. Strings make a category axis.
    Inline(Vec<Value>),
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(untagged, expecting = "\"solid\", \"dash\", \"dot\", \"dashdot\" or an array of dash lengths in points")]
pub enum Dash {
    Name(String),
    Pattern(Vec<f64>),
}

#[derive(JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
enum LevelsSchema {
    Count(u32),
    Values(Vec<f64>),
}

#[derive(JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
enum InterpolateSchema {
    On(bool),
    Grid([u32; 2]),
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SeriesKind {
    /// Connected line; add `marker` to show the points too.
    #[default]
    Line,
    /// Markers only.
    Scatter,
    /// Vertical bars. A text x column gives a category axis.
    Bar,
    /// Stair steps centered on each x (binned spectra).
    Step,
    /// Line with the area down to zero filled.
    Area,
    /// Filled band between `ymin` and `ymax`.
    Band,
    /// Histogram of the `x` (or `y`) values.
    Histogram,
    /// A curve from `expr` in x over `range`.
    Function,
    /// Colored cells: the value `z` on a grid of `x` and `y`, with a color bar.
    Heatmap,
    /// Filled contours: `z` over `x` and `y`, interpolated between the points.
    Contour,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum YAxisRef {
    #[default]
    Y,
    Y2,
}

/// Fit the series and draw the fitted curve. The parameters come back in the report.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FitOverlay {
    /// Model, as for `nungeum fit`: `"gaussian + linear"`, `"exp_decay"`, `"expr"`, …
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
    /// Starting values and constraints by parameter name.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    #[schemars(with = "std::collections::BTreeMap<String, Value>")]
    pub params: Map<String, Value>,
    /// Fit only x inside [min, max].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f64; 2]>,
    #[serde(default)]
    pub absolute_sigma: bool,
    /// `"poisson"` for raw counts: each point is weighted by its expected count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<crate::fit::Weights>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iter: Option<usize>,
    /// Draw the curve over this x interval instead of the fitted one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extend: Option<[f64; 2]>,
    /// Also draw each component of a summed model (peaks sit on the background terms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_components: Option<bool>,
    /// Write the fitted parameters into the plot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotate: Option<bool>,
    /// Legend entry for the curve. Default "Fit"; `""` hides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<Dash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_width: Option<f64>,
}

/// One thing drawn in a panel.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SeriesSpec {
    #[serde(default, rename = "type")]
    pub kind: SeriesKind,
    /// Dataset name from the figure's `data`, or a file path. Optional when the figure has one dataset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// x values. Default: the first numeric column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<ColRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<ColRef>,
    /// Values of a `heatmap`: a column (one row per point), `"*"` or a list of
    /// columns whose names are the positions along the other axis, or a matrix
    /// `[[…], […]]` with one inner array per y.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<ColRef>,
    /// Colors of a `heatmap`: `viridis` (default), `plasma`, `inferno`, `grayscale`,
    /// `coolwarm` (for values on both sides of zero), any with `-r` for reversed,
    /// or a list of colors from low to high.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colormap: Option<Value>,
    /// `false` leaves out the color bar of a `heatmap`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colorbar: Option<bool>,
    /// Contour lines of a `contour`, or drawn over a `heatmap`: about how many, or a list
    /// of values. Their look: `color`, `line_width` (0 for none), `dash`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<LevelsSchema>")]
    pub levels: Option<Value>,
    /// Write the value on the contour lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_labels: Option<bool>,
    /// Join scattered points of a `heatmap` or `contour` by linear interpolation.
    /// `[nx, ny]` sets the grid drawn for a heatmap (default 100 × 100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<InterpolateSchema>")]
    pub interpolate: Option<Value>,
    /// Write the value into each cell of a `heatmap`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_values: Option<bool>,
    /// Vertical error bars (± this), and the uncertainties used by `fit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yerr: Option<ColRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xerr: Option<ColRef>,
    /// Lower edge of a `band`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ymin: Option<ColRef>,
    /// Upper edge of a `band`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ymax: Option<ColRef>,
    /// Legend entry. Series without a label are left out of the legend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `#rrggbb`, a color name, or `C0`…`C9` for a palette slot. Default: next palette color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<Dash>,
    /// `circle`, `square`, `triangle`, `triangle_down`, `diamond`, `plus`, `cross`, `star` or `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    /// Marker diameter in points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker_size: Option<f64>,
    /// Marker interior: a color, `"white"` or `"none"` for open markers. Default: the series color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker_fill: Option<String>,
    /// 0 (invisible) to 1 (opaque).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    /// Fill color of bars, areas and bands. Default: the series color. `"none"` leaves
    /// a `contour` unfilled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    /// Which y axis the series belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<YAxisRef>,
    /// Data operations applied before drawing; x and y default to this series' columns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transform: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<FitOverlay>,
    /// Formula in x for a `function` series, e.g. `"sin(x)/x"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
    /// x interval of a `function` series. Default: the x extent of the other series.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f64; 2]>,
    /// Number of points of a `function` series (default 400).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<usize>,
    /// Number of histogram bins. Default: Freedman–Diaconis rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bins: Option<usize>,
    /// Histogram as probability density instead of counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<bool>,
    /// Bar width as a fraction of the space per bar (default 0.8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar_width: Option<f64>,
    /// Multiply y by this before drawing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// Add this to y before drawing (stacked spectra).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Coords {
    /// Positions in axis units.
    #[default]
    Data,
    /// Fractions of the plot area: (0, 0) bottom left, (1, 1) top right.
    Axes,
}

/// Something added on top of the data.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Annotation {
    /// Text at (x, y). `anchor` says which point of the text sits there:
    /// `bottom-left` (default), `center`, `top-right`, `left`, … Use `\n` for line breaks.
    Text {
        x: f64,
        y: f64,
        text: String,
        #[serde(default)]
        coords: Coords,
        #[serde(default)]
        anchor: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        font_size: Option<f64>,
        /// Counter-clockwise rotation in degrees.
        #[serde(default)]
        rotate: Option<f64>,
    },
    /// Arrow from (x1, y1) to its head at (x2, y2), with optional text at the tail.
    Arrow {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        coords: Coords,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        line_width: Option<f64>,
    },
    /// Horizontal line across the panel at y.
    Hline {
        y: f64,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        dash: Option<Dash>,
        #[serde(default)]
        line_width: Option<f64>,
        #[serde(default)]
        label: Option<String>,
    },
    /// Vertical line across the panel at x.
    Vline {
        x: f64,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        dash: Option<Dash>,
        #[serde(default)]
        line_width: Option<f64>,
        #[serde(default)]
        label: Option<String>,
    },
    /// Shaded horizontal band between y1 and y2.
    Hspan {
        y1: f64,
        y2: f64,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        opacity: Option<f64>,
    },
    /// Shaded vertical band between x1 and x2.
    Vspan {
        x1: f64,
        x2: f64,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        opacity: Option<f64>,
    },
    /// Straight line segment.
    Line {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        coords: Coords,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        dash: Option<Dash>,
        #[serde(default)]
        line_width: Option<f64>,
    },
    /// Rectangle with corners (x1, y1) and (x2, y2).
    Rect {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        coords: Coords,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        opacity: Option<f64>,
        #[serde(default)]
        line_width: Option<f64>,
    },
}

/// The legend. Short forms: `false` hides it, a string is the position.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LegendSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<bool>,
    /// `best` (default: the corner with the least data under it), `top-right`,
    /// `top-left`, `bottom-right`, `bottom-left`, `top`, `bottom`, `left`,
    /// `right`, `center`, or `outside-right`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<usize>,
    /// Draw a box around the legend (default false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
}

impl Shorthand for LegendSpec {
    const EXPECTING: &'static str = "a legend position (string), true/false, or a legend object";
    fn from_str(s: &str) -> Self {
        LegendSpec { position: Some(s.to_string()), ..Default::default() }
    }
    fn from_bool(b: bool) -> Option<Self> {
        Some(LegendSpec { show: Some(b), ..Default::default() })
    }
}

/// One set of axes in a multi-panel figure.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PanelSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Panel letter drawn bold at the top-left corner, e.g. `"a"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<Short<AxisSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<Short<AxisSpec>>,
    /// Second y axis on the right, used by series with `"axis": "y2"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y2: Option<Short<AxisSpec>>,
    /// Color scale of a heatmap: label, `min`, `max`, `scale`: "log", ticks and format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<Short<AxisSpec>>,
    #[serde(default)]
    pub series: Vec<SeriesSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legend: Option<Short<LegendSpec>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<Annotation>,
    /// Grid cell (0-based). Default: panels fill the grid row by row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub col: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rowspan: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colspan: Option<usize>,
}

/// Arrangement of the panels.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayoutSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<usize>,
    /// Horizontal gap between panels, in units of the font size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hgap: Option<f64>,
    /// Vertical gap between panels, in units of the font size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vgap: Option<f64>,
    /// Panels in one column share the x range; only the bottom one is labelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_x: Option<bool>,
    /// Panels in one row share the y range; only the left one is labelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_y: Option<bool>,
    /// Letter the panels a, b, c, … automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<bool>,
}

/// A figure. For one panel put `x`, `y`, `series` at the top level; for
/// several, use `panels`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FigureSpec {
    /// Figure width in `unit`. Default 85 mm (one journal column).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    /// Figure height in `unit`. Default: 0.75 × width per row of panels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    /// `single` (85 mm, default), `double` (178 mm wide), `slide` (large fonts, 16:9) or `square`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<StyleSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Datasets: one source, or a map of name → source. A source is a file
    /// path, `{"file": …}` with read options, or `{"columns": {"x": […], "y": […]}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<Short<AxisSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<Short<AxisSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y2: Option<Short<AxisSpec>>,
    /// Color scale of a heatmap: label, `min`, `max`, `scale`: "log", ticks and format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<Short<AxisSpec>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<SeriesSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legend: Option<Short<LegendSpec>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<Annotation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<PanelSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutSpec>,
    /// Resolution of PNG output (default 300).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpi: Option<f64>,
    /// Output file or files; the extension picks the format (`.png`, `.svg`, `.pdf`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
}
