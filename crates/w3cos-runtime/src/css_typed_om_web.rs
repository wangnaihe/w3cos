//! Deterministic data-oriented CSS Typed OM values.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use w3cos_core::Value;

type UnitMap = BTreeMap<String, i32>;
type SumItem = (f64, UnitMap);
type SumValue = Vec<SumItem>;

pub const CLASS_NAMES: &[&str] = &[
    "CSSStyleValue",
    "CSSKeywordValue",
    "CSSNumericValue",
    "CSSUnitValue",
    "CSSMathValue",
    "CSSMathSum",
    "CSSMathProduct",
    "CSSMathNegate",
    "CSSMathInvert",
    "CSSMathMin",
    "CSSMathMax",
    "CSSMathClamp",
    "CSSNumericArray",
    "CSSUnparsedValue",
    "CSSVariableReferenceValue",
    "CSSImageValue",
    "CSSPositionValue",
    "CSSTransformComponent",
    "CSSMatrixComponent",
    "CSSPerspective",
    "CSSRotate",
    "CSSScale",
    "CSSSkew",
    "CSSSkewX",
    "CSSSkewY",
    "CSSTranslate",
    "CSSTransformValue",
    "StylePropertyMapReadOnly",
    "StylePropertyMap",
];

thread_local! {
    static CLASSES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
}

fn type_error(message: &str) -> Value {
    Value::object(HashMap::from([
        ("name".into(), Value::string("TypeError")),
        ("message".into(), Value::string(message)),
    ]))
}

fn throw_type(message: &str) -> ! {
    w3cos_core::throw_value(type_error(message));
}

const RELATIVE_LENGTH_UNITS: &[&str] = &[
    "em", "rem", "ex", "rex", "cap", "rcap", "ch", "rch", "ic", "ric", "lh", "rlh", "vw", "vh",
    "vi", "vb", "vmin", "vmax", "svw", "svh", "svi", "svb", "svmin", "svmax", "lvw", "lvh", "lvi",
    "lvb", "lvmin", "lvmax", "dvw", "dvh", "dvi", "dvb", "dvmin", "dvmax", "cqw", "cqh", "cqi",
    "cqb", "cqmin", "cqmax",
];

const NUMERIC_FACTORIES: &[(&str, &str)] = &[
    ("number", "number"),
    ("percent", "percent"),
    ("em", "em"),
    ("ex", "ex"),
    ("ch", "ch"),
    ("ic", "ic"),
    ("rem", "rem"),
    ("lh", "lh"),
    ("rlh", "rlh"),
    ("vw", "vw"),
    ("vh", "vh"),
    ("vi", "vi"),
    ("vb", "vb"),
    ("vmin", "vmin"),
    ("vmax", "vmax"),
    ("cm", "cm"),
    ("mm", "mm"),
    ("Q", "Q"),
    ("in", "in"),
    ("pt", "pt"),
    ("pc", "pc"),
    ("px", "px"),
    ("deg", "deg"),
    ("grad", "grad"),
    ("rad", "rad"),
    ("turn", "turn"),
    ("s", "s"),
    ("ms", "ms"),
    ("Hz", "Hz"),
    ("kHz", "kHz"),
    ("dpi", "dpi"),
    ("dpcm", "dpcm"),
    ("dppx", "dppx"),
    ("fr", "fr"),
];

/// Install CSS Typed OM numeric factory functions (`CSS.px`, `CSS.em`, …).
pub fn install_numeric_factories(css: &Value) {
    for &(name, unit) in NUMERIC_FACTORIES {
        let unit = unit.to_string();
        css.set_property(
            name,
            Value::function(move |_, args| {
                unit_value(
                    args.first().map(Value::to_number).unwrap_or(0.0),
                    unit.clone(),
                )
            }),
        );
    }
}

fn canonicalize_unit(unit: &str) -> Option<&'static str> {
    let trimmed = unit.trim();
    if trimmed.eq_ignore_ascii_case("px") {
        return Some("px");
    }
    if trimmed.eq_ignore_ascii_case("cm") {
        return Some("cm");
    }
    if trimmed.eq_ignore_ascii_case("mm") {
        return Some("mm");
    }
    if trimmed.eq_ignore_ascii_case("q") {
        return Some("Q");
    }
    if trimmed.eq_ignore_ascii_case("in") {
        return Some("in");
    }
    if trimmed.eq_ignore_ascii_case("pc") {
        return Some("pc");
    }
    if trimmed.eq_ignore_ascii_case("pt") {
        return Some("pt");
    }
    if trimmed.eq_ignore_ascii_case("deg") {
        return Some("deg");
    }
    if trimmed.eq_ignore_ascii_case("grad") {
        return Some("grad");
    }
    if trimmed.eq_ignore_ascii_case("rad") {
        return Some("rad");
    }
    if trimmed.eq_ignore_ascii_case("turn") {
        return Some("turn");
    }
    if trimmed.eq_ignore_ascii_case("s") {
        return Some("s");
    }
    if trimmed.eq_ignore_ascii_case("ms") {
        return Some("ms");
    }
    if trimmed.eq_ignore_ascii_case("hz") {
        return Some("Hz");
    }
    if trimmed.eq_ignore_ascii_case("khz") {
        return Some("kHz");
    }
    if trimmed.eq_ignore_ascii_case("dppx") {
        return Some("dppx");
    }
    if trimmed.eq_ignore_ascii_case("x") {
        return Some("x");
    }
    if trimmed.eq_ignore_ascii_case("dpi") {
        return Some("dpi");
    }
    if trimmed.eq_ignore_ascii_case("dpcm") {
        return Some("dpcm");
    }
    if trimmed.eq_ignore_ascii_case("number") {
        return Some("number");
    }
    if trimmed.eq_ignore_ascii_case("percent") || trimmed == "%" {
        return Some("percent");
    }
    if trimmed.eq_ignore_ascii_case("fr") {
        return Some("fr");
    }
    RELATIVE_LENGTH_UNITS
        .iter()
        .copied()
        .find(|candidate| trimmed.eq_ignore_ascii_case(candidate))
}

fn conversion_basis(unit: &str) -> Option<(&'static str, f64)> {
    let unit = canonicalize_unit(unit)?;
    Some(match unit {
        "px" => ("px", 1.0),
        "cm" => ("px", 96.0 / 2.54),
        "mm" => ("px", 96.0 / 25.4),
        "Q" => ("px", 96.0 / 101.6),
        "in" => ("px", 96.0),
        "pc" => ("px", 16.0),
        "pt" => ("px", 96.0 / 72.0),
        "deg" => ("deg", 1.0),
        "grad" => ("deg", 0.9),
        "rad" => ("deg", 180.0 / std::f64::consts::PI),
        "turn" => ("deg", 360.0),
        "s" => ("s", 1.0),
        "ms" => ("s", 0.001),
        "Hz" => ("Hz", 1.0),
        "kHz" => ("Hz", 1000.0),
        "dppx" | "x" => ("dppx", 1.0),
        "dpi" => ("dppx", 1.0 / 96.0),
        "dpcm" => ("dppx", 2.54 / 96.0),
        other => (other, 1.0),
    })
}

fn conversion_basis_owned(unit: &str) -> (String, f64) {
    match conversion_basis(unit) {
        Some((basis, factor)) => (basis.to_string(), factor),
        None => (unit.trim().to_ascii_lowercase(), 1.0),
    }
}

fn units_compatible(left: &str, right: &str) -> bool {
    conversion_basis_owned(left).0 == conversion_basis_owned(right).0
}

fn is_instance(value: &Value, name: &str) -> bool {
    w3cos_core::class::instance_of(value, &class(name))
}

fn child_values(value: &Value) -> Vec<Value> {
    value.get_property("values").iter().collect()
}

fn as_numeric(value: &Value) -> Option<Value> {
    if value.is_number() {
        Some(unit_value(value.to_number(), "number".into()))
    } else if is_instance(value, "CSSNumericValue") {
        Some(value.clone())
    } else {
        None
    }
}

fn rectify_numberish(value: Value) -> Value {
    as_numeric(&value)
        .unwrap_or_else(|| throw_type("CSSNumberish value must be a number or CSSNumericValue"))
}

#[derive(Clone, Debug, Default, PartialEq)]
struct NumericType {
    length: i32,
    angle: i32,
    time: i32,
    frequency: i32,
    resolution: i32,
    flex: i32,
    percent: i32,
    other: BTreeMap<String, i32>,
}

impl NumericType {
    fn length() -> Self {
        Self {
            length: 1,
            ..Self::default()
        }
    }

    fn with_base(mut self, field: fn(&mut Self) -> &mut i32) -> Self {
        *field(&mut self) = 1;
        self
    }

    fn is_percent_only(&self) -> bool {
        *self
            == Self {
                percent: 1,
                ..Self::default()
            }
    }

    fn is_single_non_percent_dimension(&self) -> bool {
        let non_percent = [
            self.length,
            self.angle,
            self.time,
            self.frequency,
            self.resolution,
            self.flex,
        ];
        self.percent == 0
            && self.other.is_empty()
            && non_percent.iter().filter(|power| **power != 0).count() == 1
            && non_percent.iter().any(|power| *power == 1)
    }

    fn scale(&mut self, power: i32) {
        self.length *= power;
        self.angle *= power;
        self.time *= power;
        self.frequency *= power;
        self.resolution *= power;
        self.flex *= power;
        self.percent *= power;
        for value in self.other.values_mut() {
            *value *= power;
        }
        self.other.retain(|_, value| *value != 0);
    }

    fn invert(mut self) -> Self {
        self.scale(-1);
        self
    }
}

fn type_from_canonical_unit(unit: &str) -> Option<NumericType> {
    Some(match unit {
        "number" => NumericType::default(),
        "percent" => NumericType::default().with_base(|ty| &mut ty.percent),
        "px" | "cm" | "mm" | "Q" | "in" | "pc" | "pt" => NumericType::length(),
        "deg" | "grad" | "rad" | "turn" => NumericType::default().with_base(|ty| &mut ty.angle),
        "s" | "ms" => NumericType::default().with_base(|ty| &mut ty.time),
        "Hz" | "kHz" => NumericType::default().with_base(|ty| &mut ty.frequency),
        "dppx" | "x" | "dpi" | "dpcm" => NumericType::default().with_base(|ty| &mut ty.resolution),
        "fr" => NumericType::default().with_base(|ty| &mut ty.flex),
        other if RELATIVE_LENGTH_UNITS.contains(&other) => NumericType::length(),
        _ => return None,
    })
}

fn type_from_unit(unit: &str) -> NumericType {
    match canonicalize_unit(unit).and_then(type_from_canonical_unit) {
        Some(ty) => ty,
        None => NumericType {
            other: BTreeMap::from([(unit.trim().to_ascii_lowercase(), 1)]),
            ..NumericType::default()
        },
    }
}

fn add_maps(left: &UnitMap, right: &UnitMap) -> UnitMap {
    let mut result = left.clone();
    for (unit, power) in right {
        let entry = result.entry(unit.clone()).or_insert(0);
        *entry += power;
        if *entry == 0 {
            result.remove(unit);
        }
    }
    result
}

fn add_types(left: &NumericType, right: &NumericType) -> Option<NumericType> {
    if left == right {
        return Some(left.clone());
    }
    if left.is_percent_only() && right.is_single_non_percent_dimension() {
        return Some(right.clone());
    }
    if right.is_percent_only() && left.is_single_non_percent_dimension() {
        return Some(left.clone());
    }
    None
}

fn mul_types(left: &NumericType, right: &NumericType) -> NumericType {
    NumericType {
        length: left.length + right.length,
        angle: left.angle + right.angle,
        time: left.time + right.time,
        frequency: left.frequency + right.frequency,
        resolution: left.resolution + right.resolution,
        flex: left.flex + right.flex,
        percent: left.percent + right.percent,
        other: add_maps(&left.other, &right.other),
    }
}

fn type_from_unit_map(map: &UnitMap) -> Option<NumericType> {
    let mut ty = NumericType::default();
    for (unit, power) in map {
        let mut unit_ty = type_from_unit(unit);
        unit_ty.scale(*power);
        ty = mul_types(&ty, &unit_ty);
    }
    Some(ty)
}

fn value_type(value: &Value) -> Option<NumericType> {
    let value = as_numeric(value)?;
    if is_instance(&value, "CSSUnitValue") {
        return Some(type_from_unit(&value.get_property("unit").to_js_string()));
    }
    if is_instance(&value, "CSSMathSum")
        || is_instance(&value, "CSSMathMin")
        || is_instance(&value, "CSSMathMax")
        || is_instance(&value, "CSSMathClamp")
    {
        let mut acc: Option<NumericType> = None;
        for child in child_values(&value) {
            let child_ty = value_type(&child)?;
            acc = Some(match acc {
                None => child_ty,
                Some(prev) => add_types(&prev, &child_ty)?,
            });
        }
        return Some(acc.unwrap_or_default());
    }
    if is_instance(&value, "CSSMathProduct") {
        let mut acc = NumericType::default();
        for child in child_values(&value) {
            acc = mul_types(&acc, &value_type(&child)?);
        }
        return Some(acc);
    }
    if is_instance(&value, "CSSMathNegate") {
        return value_type(&value.get_property("value"));
    }
    if is_instance(&value, "CSSMathInvert") {
        return value_type(&value.get_property("value")).map(NumericType::invert);
    }
    None
}

fn merge_sum_item(values: &mut SumValue, item: SumItem) {
    if let Some(existing) = values.iter_mut().find(|(_, map)| *map == item.1) {
        existing.0 += item.0;
    } else {
        values.push(item);
    }
}

fn create_sum_value(value: &Value) -> Option<SumValue> {
    let value = as_numeric(value)?;
    if is_instance(&value, "CSSUnitValue") {
        let unit = value.get_property("unit").to_js_string();
        let amount = value.get_property("value").to_number();
        let (basis, factor) = conversion_basis_owned(&unit);
        let amount = amount * factor;
        if basis == "number" {
            return Some(vec![(amount, UnitMap::new())]);
        }
        let mut map = UnitMap::new();
        map.insert(basis, 1);
        return Some(vec![(amount, map)]);
    }
    if is_instance(&value, "CSSMathSum") {
        let mut values = SumValue::new();
        for child in child_values(&value) {
            for item in create_sum_value(&child)? {
                merge_sum_item(&mut values, item);
            }
        }
        let mut acc: Option<NumericType> = None;
        for (_, map) in &values {
            let ty = type_from_unit_map(map)?;
            acc = Some(match acc {
                None => ty,
                Some(prev) => add_types(&prev, &ty)?,
            });
        }
        let _ = acc;
        return Some(values);
    }
    if is_instance(&value, "CSSMathNegate") {
        let mut values = create_sum_value(&value.get_property("value"))?;
        for (amount, _) in &mut values {
            *amount = -*amount;
        }
        return Some(values);
    }
    if is_instance(&value, "CSSMathProduct") {
        let mut values = vec![(1.0, UnitMap::new())];
        for child in child_values(&value) {
            let next = create_sum_value(&child)?;
            let mut temp = SumValue::new();
            for (left_value, left_map) in &values {
                for (right_value, right_map) in &next {
                    let map = add_maps(left_map, right_map);
                    temp.push((left_value * right_value, map));
                }
            }
            values = temp;
        }
        return Some(values);
    }
    if is_instance(&value, "CSSMathInvert") {
        let values = create_sum_value(&value.get_property("value"))?;
        if values.len() != 1 {
            return None;
        }
        let (amount, map) = &values[0];
        if *amount == 0.0 {
            return None;
        }
        let inverted: UnitMap = map
            .iter()
            .filter_map(|(unit, power)| {
                let power = -power;
                (power != 0).then(|| (unit.clone(), power))
            })
            .collect();
        return Some(vec![(1.0 / *amount, inverted)]);
    }
    if is_instance(&value, "CSSMathMin") || is_instance(&value, "CSSMathMax") {
        let args = child_values(&value)
            .into_iter()
            .map(|child| create_sum_value(&child))
            .collect::<Option<Vec<_>>>()?;
        if args.is_empty() || args.iter().any(|item| item.len() != 1) {
            return None;
        }
        let map = &args[0][0].1;
        if args.iter().any(|item| item[0].1 != *map) {
            return None;
        }
        let pick = if is_instance(&value, "CSSMathMin") {
            args.iter()
                .min_by(|left, right| left[0].0.total_cmp(&right[0].0))
        } else {
            args.iter()
                .max_by(|left, right| left[0].0.total_cmp(&right[0].0))
        }?;
        return Some(vec![pick[0].clone()]);
    }
    if is_instance(&value, "CSSMathClamp") {
        let children = child_values(&value);
        if children.len() != 3 {
            return None;
        }
        let lower = create_sum_value(&children[0])?;
        let mid = create_sum_value(&children[1])?;
        let upper = create_sum_value(&children[2])?;
        if lower.len() != 1 || mid.len() != 1 || upper.len() != 1 {
            return None;
        }
        if lower[0].1 != mid[0].1 || mid[0].1 != upper[0].1 {
            return None;
        }
        let clamped = lower[0].0.max(mid[0].0.min(upper[0].0));
        return Some(vec![(clamped, mid[0].1.clone())]);
    }
    None
}

fn unit_from_sum_item(item: &SumItem) -> Option<Value> {
    let (amount, map) = item;
    if map.is_empty() {
        return Some(unit_value(*amount, "number".into()));
    }
    if map.len() != 1 {
        return None;
    }
    let (unit, power) = map.iter().next()?;
    if *power != 1 {
        return None;
    }
    Some(unit_value(*amount, unit.clone()))
}

fn convert_unit_value(value: &Value, to_unit: &str) -> Option<Value> {
    let from_unit = value.get_property("unit").to_js_string();
    let amount = value.get_property("value").to_number();
    let (from_basis, from_factor) = conversion_basis_owned(&from_unit);
    let (to_basis, to_factor) = conversion_basis_owned(to_unit);
    if from_basis != to_basis || to_factor == 0.0 {
        return None;
    }
    Some(unit_value(
        amount * from_factor / to_factor,
        to_unit.to_string(),
    ))
}

fn resolve_target_unit(this: &Value, unit: &str) -> String {
    if let Some(canonical) = canonicalize_unit(unit) {
        return canonical.to_string();
    }
    if is_instance(this, "CSSUnitValue") {
        let current = this.get_property("unit").to_js_string();
        if current.trim().eq_ignore_ascii_case(unit.trim()) {
            return current;
        }
    }
    throw_type("invalid or unknown CSS unit");
}

fn numeric_to(this: Value, unit: String) -> Value {
    let requested = resolve_target_unit(&this, &unit);
    let sum = create_sum_value(&this)
        .unwrap_or_else(|| throw_type("CSS numeric value cannot be converted to a single unit"));
    if sum.len() != 1 {
        throw_type("CSS numeric value cannot be converted to a single unit");
    }
    let item = unit_from_sum_item(&sum[0])
        .unwrap_or_else(|| throw_type("CSS numeric value cannot be converted to a single unit"));
    convert_unit_value(&item, &requested)
        .unwrap_or_else(|| throw_type("incompatible CSS numeric unit conversion"))
}

fn numeric_to_sum(this: Value, units: Vec<Value>) -> Value {
    let requested = units
        .iter()
        .map(|unit| {
            canonicalize_unit(&unit.to_js_string())
                .map(str::to_string)
                .unwrap_or_else(|| throw_type("invalid or unknown CSS unit"))
        })
        .collect::<Vec<_>>();
    let sum = create_sum_value(&this)
        .unwrap_or_else(|| throw_type("CSS numeric value cannot be converted to a sum"));
    let mut values = sum
        .iter()
        .map(|item| {
            unit_from_sum_item(item)
                .unwrap_or_else(|| throw_type("CSS numeric value cannot be converted to a sum"))
        })
        .collect::<Vec<_>>();
    if requested.is_empty() {
        values.sort_by(|left, right| {
            left.get_property("unit")
                .to_js_string()
                .cmp(&right.get_property("unit").to_js_string())
        });
        return math_value("CSSMathSum", values);
    }
    let mut result = Vec::new();
    for unit in requested {
        let mut total = 0.0;
        values.retain(|value| {
            let value_unit = value.get_property("unit").to_js_string();
            if units_compatible(&value_unit, &unit) {
                if let Some(converted) = convert_unit_value(value, &unit) {
                    total += converted.get_property("value").to_number();
                    return false;
                }
            }
            true
        });
        result.push(unit_value(total, unit));
    }
    if !values.is_empty() {
        throw_type("requested units cannot represent remaining CSS numeric terms");
    }
    math_value("CSSMathSum", result)
}

fn same_unit_of_unit_values(values: &[Value]) -> Option<String> {
    let mut unit = None;
    for value in values {
        if !is_instance(value, "CSSUnitValue") {
            return None;
        }
        let next = value.get_property("unit").to_js_string();
        match &unit {
            None => unit = Some(next),
            Some(prev) if prev != &next => return None,
            Some(_) => {}
        }
    }
    unit
}

fn fold_unit_values(values: &[Value], op: impl Fn(f64, f64) -> f64) -> Option<f64> {
    let mut amounts = values
        .iter()
        .map(|value| value.get_property("value").to_number());
    let first = amounts.next()?;
    Some(amounts.fold(first, op))
}

fn require_addable_types(values: &[Value]) {
    let mut acc: Option<NumericType> = None;
    for value in values {
        let ty = value_type(value).unwrap_or_else(|| throw_type("incompatible CSS numeric types"));
        acc = Some(match acc {
            None => ty,
            Some(prev) => add_types(&prev, &ty)
                .unwrap_or_else(|| throw_type("incompatible CSS numeric types")),
        });
    }
}

fn numeric_add(this: Value, args: Vec<Value>) -> Value {
    let mut values = Vec::new();
    if is_instance(&this, "CSSMathSum") {
        values.extend(child_values(&this));
    } else {
        values.push(this);
    }
    values.extend(args.into_iter().map(rectify_numberish));
    if let Some(unit) = same_unit_of_unit_values(&values)
        && let Some(sum) = fold_unit_values(&values, |left, right| left + right)
    {
        return unit_value(sum, unit);
    }
    require_addable_types(&values);
    math_value("CSSMathSum", values)
}

fn negate_numeric(value: Value) -> Value {
    let value = rectify_numberish(value);
    if is_instance(&value, "CSSMathNegate") {
        return value.get_property("value");
    }
    if is_instance(&value, "CSSUnitValue") {
        return unit_value(
            -value.get_property("value").to_number(),
            value.get_property("unit").to_js_string(),
        );
    }
    math_value("CSSMathNegate", vec![value])
}

fn invert_numeric(value: Value) -> Value {
    let value = rectify_numberish(value);
    if is_instance(&value, "CSSMathInvert") {
        return value.get_property("value");
    }
    if is_instance(&value, "CSSUnitValue") && value.get_property("unit").to_js_string() == "number"
    {
        let amount = value.get_property("value").to_number();
        if amount == 0.0 {
            w3cos_core::throw_value(Value::object(HashMap::from([
                ("name".into(), Value::string("RangeError")),
                (
                    "message".into(),
                    Value::string("Cannot invert a CSS number of zero"),
                ),
            ])));
        }
        return unit_value(1.0 / amount, "number".into());
    }
    math_value("CSSMathInvert", vec![value])
}

fn numeric_mul(this: Value, args: Vec<Value>) -> Value {
    let mut values = Vec::new();
    if is_instance(&this, "CSSMathProduct") {
        values.extend(child_values(&this));
    } else {
        values.push(this);
    }
    values.extend(args.into_iter().map(rectify_numberish));
    if values
        .iter()
        .all(|value| is_instance(value, "CSSUnitValue"))
    {
        let units = values
            .iter()
            .map(|value| value.get_property("unit").to_js_string())
            .collect::<Vec<_>>();
        let number_count = units.iter().filter(|unit| *unit == "number").count();
        if number_count == values.len() || (number_count + 1 == values.len() && !units.is_empty()) {
            if let Some(product) = fold_unit_values(&values, |left, right| left * right) {
                let unit = units
                    .into_iter()
                    .find(|unit| unit != "number")
                    .unwrap_or_else(|| "number".to_string());
                return unit_value(product, unit);
            }
        }
    }
    math_value("CSSMathProduct", values)
}

fn numeric_min_max(this: Value, args: Vec<Value>, class_name: &'static str, is_min: bool) -> Value {
    let mut values = Vec::new();
    if is_instance(&this, class_name) {
        values.extend(child_values(&this));
    } else {
        values.push(this);
    }
    values.extend(args.into_iter().map(rectify_numberish));
    if let Some(unit) = same_unit_of_unit_values(&values)
        && let Some(result) = fold_unit_values(&values, |left, right| {
            if is_min {
                left.min(right)
            } else {
                left.max(right)
            }
        })
    {
        return unit_value(result, unit);
    }
    require_addable_types(&values);
    math_value(class_name, values)
}

fn equal_numeric_values(left: &Value, right: &Value) -> bool {
    if is_instance(left, "CSSUnitValue") && is_instance(right, "CSSUnitValue") {
        let left_unit = left.get_property("unit").to_js_string();
        let right_unit = right.get_property("unit").to_js_string();
        let left_value = left.get_property("value").to_number();
        let right_value = right.get_property("value").to_number();
        if left_unit == right_unit && left_value == right_value {
            return true;
        }
        let (left_basis, left_factor) = conversion_basis_owned(&left_unit);
        let (right_basis, right_factor) = conversion_basis_owned(&right_unit);
        return left_basis == right_basis && left_value * left_factor == right_value * right_factor;
    }
    if is_instance(left, "CSSMathSum") && is_instance(right, "CSSMathSum")
        || is_instance(left, "CSSMathProduct") && is_instance(right, "CSSMathProduct")
        || is_instance(left, "CSSMathMin") && is_instance(right, "CSSMathMin")
        || is_instance(left, "CSSMathMax") && is_instance(right, "CSSMathMax")
    {
        let left_values = child_values(left);
        let right_values = child_values(right);
        return left_values.len() == right_values.len()
            && left_values
                .iter()
                .zip(right_values.iter())
                .all(|(left, right)| equal_numeric_values(left, right));
    }
    if is_instance(left, "CSSMathClamp") && is_instance(right, "CSSMathClamp") {
        return ["lower", "value", "upper"].iter().all(|member| {
            equal_numeric_values(&left.get_property(member), &right.get_property(member))
        });
    }
    if (is_instance(left, "CSSMathNegate") && is_instance(right, "CSSMathNegate"))
        || (is_instance(left, "CSSMathInvert") && is_instance(right, "CSSMathInvert"))
    {
        return equal_numeric_values(&left.get_property("value"), &right.get_property("value"));
    }
    serialize_value(left) == serialize_value(right)
}

fn set_identity(value: &Value, name: &str) {
    w3cos_core::class::set_prototype_of(value, &class(name).get_property("prototype"));
}

pub(crate) fn serialize_value(value: &Value) -> String {
    let method = value.get_property("toString");
    if method.is_function() {
        method.call(value.clone(), vec![]).to_js_string()
    } else {
        value.to_js_string()
    }
}

fn keyword_value(input: Value) -> Value {
    let value = Value::object(HashMap::from([(
        "value".into(),
        Value::string(&input.to_js_string()),
    )]));
    value.set_property(
        "toString",
        Value::function(|this, _| Value::string(&this.get_property("value").to_js_string())),
    );
    set_identity(&value, "CSSKeywordValue");
    value
}

fn unit_value(number: f64, unit: String) -> Value {
    if !number.is_finite() || unit.trim().is_empty() {
        w3cos_core::throw_value(type_error(
            "CSSUnitValue requires a finite value and non-empty unit",
        ));
    }
    let value = Value::object(HashMap::from([
        ("value".into(), Value::Number(number)),
        ("unit".into(), Value::string(&unit)),
    ]));
    value.set_property(
        "toString",
        Value::function(|this, _| {
            let number = this.get_property("value").to_number();
            let number = if number.fract() == 0.0 {
                format!("{}", number as i64)
            } else {
                number.to_string()
            };
            Value::string(&format!(
                "{number}{}",
                this.get_property("unit").to_js_string()
            ))
        }),
    );
    set_identity(&value, "CSSUnitValue");
    value
}

pub(crate) fn parse_style_value(text: &str) -> Value {
    let split = text
        .char_indices()
        .find(|(_, character)| {
            !character.is_ascii_digit() && !matches!(character, '+' | '-' | '.' | 'e' | 'E')
        })
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    if !number.is_empty()
        && !unit.is_empty()
        && let Ok(number) = number.parse::<f64>()
    {
        return unit_value(number, unit.to_string());
    }
    keyword_value(Value::string(text))
}

fn numeric_array(values: Vec<Value>) -> Value {
    let array = Value::array(values);
    set_identity(&array, "CSSNumericArray");
    array
}

fn math_value(name: &'static str, input: Vec<Value>) -> Value {
    let values = numeric_array(input);
    let value = Value::object(HashMap::from([("values".into(), values.clone())]));
    if matches!(name, "CSSMathNegate" | "CSSMathInvert") {
        value.set_property("value", values.get_property("0"));
    } else if name == "CSSMathClamp" {
        value.set_property("lower", values.get_property("0"));
        value.set_property("value", values.get_property("1"));
        value.set_property("upper", values.get_property("2"));
    }
    value.set_property(
        "operator",
        Value::string(match name {
            "CSSMathSum" => "sum",
            "CSSMathProduct" => "product",
            "CSSMathNegate" => "negate",
            "CSSMathInvert" => "invert",
            "CSSMathMin" => "min",
            "CSSMathMax" => "max",
            "CSSMathClamp" => "clamp",
            _ => "sum",
        }),
    );
    value.set_property(
        "toString",
        Value::function(move |_, _| {
            let parts = values
                .iter()
                .map(|part| serialize_value(&part))
                .collect::<Vec<_>>();
            let text = match name {
                "CSSMathSum" => format!("calc({})", parts.join(" + ")),
                "CSSMathProduct" => format!("calc({})", parts.join(" * ")),
                "CSSMathNegate" => {
                    format!("calc(-({}))", parts.first().cloned().unwrap_or_default())
                }
                "CSSMathInvert" => {
                    format!("calc(1 / ({}))", parts.first().cloned().unwrap_or_default())
                }
                "CSSMathMin" => format!("min({})", parts.join(", ")),
                "CSSMathMax" => format!("max({})", parts.join(", ")),
                "CSSMathClamp" => format!("clamp({})", parts.join(", ")),
                _ => unreachable!(),
            };
            Value::string(&text)
        }),
    );
    set_identity(&value, name);
    value
}

fn unparsed_value(input: Value) -> Value {
    let value = Value::array(input.iter().collect());
    value.set_property(
        "toString",
        Value::function(|this, _| {
            Value::string(
                &this
                    .iter()
                    .map(|part| serialize_value(&part))
                    .collect::<Vec<_>>()
                    .join(""),
            )
        }),
    );
    set_identity(&value, "CSSUnparsedValue");
    value
}

fn transform_component(name: &'static str, args: Vec<Value>) -> Value {
    let value = Value::object(HashMap::new());
    match name {
        "CSSMatrixComponent" => value.set_property(
            "matrix",
            args.first().cloned().unwrap_or_else(|| {
                w3cos_core::class::construct(&crate::geometry_web::class("DOMMatrix"), vec![])
            }),
        ),
        "CSSPerspective" => {
            value.set_property("length", args.first().cloned().unwrap_or(Value::Undefined))
        }
        "CSSRotate" => {
            value.set_property("angle", args.first().cloned().unwrap_or(Value::Undefined));
            value.set_property("x", Value::Number(0.0));
            value.set_property("y", Value::Number(0.0));
            value.set_property("z", Value::Number(1.0));
        }
        "CSSScale" => {
            value.set_property("x", args.first().cloned().unwrap_or(Value::Number(1.0)));
            value.set_property("y", args.get(1).cloned().unwrap_or(Value::Number(1.0)));
            value.set_property("z", args.get(2).cloned().unwrap_or(Value::Number(1.0)));
        }
        "CSSSkew" => {
            value.set_property("ax", args.first().cloned().unwrap_or(Value::Undefined));
            value.set_property("ay", args.get(1).cloned().unwrap_or(Value::Undefined));
        }
        "CSSSkewX" => {
            value.set_property("ax", args.first().cloned().unwrap_or(Value::Undefined));
        }
        "CSSSkewY" => {
            value.set_property("ay", args.first().cloned().unwrap_or(Value::Undefined));
        }
        "CSSTranslate" => {
            value.set_property("x", args.first().cloned().unwrap_or(Value::Undefined));
            value.set_property("y", args.get(1).cloned().unwrap_or(Value::Undefined));
            value.set_property("z", args.get(2).cloned().unwrap_or(Value::Number(0.0)));
        }
        _ => {}
    }
    value.set_property("is2D", Value::Bool(true));
    value.set_property(
        "toMatrix",
        Value::function(|_, _| {
            w3cos_core::class::construct(&crate::geometry_web::class("DOMMatrix"), vec![])
        }),
    );
    value.set_property(
        "toString",
        Value::function(move |this, _| {
            let text = match name {
                "CSSMatrixComponent" => this.get_property("matrix").to_js_string(),
                "CSSPerspective" => {
                    format!(
                        "perspective({})",
                        serialize_value(&this.get_property("length"))
                    )
                }
                "CSSRotate" => {
                    format!("rotate({})", serialize_value(&this.get_property("angle")))
                }
                "CSSScale" => format!(
                    "scale({}, {})",
                    serialize_value(&this.get_property("x")),
                    serialize_value(&this.get_property("y"))
                ),
                "CSSSkew" => format!(
                    "skew({}, {})",
                    serialize_value(&this.get_property("ax")),
                    serialize_value(&this.get_property("ay"))
                ),
                "CSSSkewX" => {
                    format!("skewX({})", serialize_value(&this.get_property("ax")))
                }
                "CSSSkewY" => {
                    format!("skewY({})", serialize_value(&this.get_property("ay")))
                }
                "CSSTranslate" => format!(
                    "translate({}, {})",
                    serialize_value(&this.get_property("x")),
                    serialize_value(&this.get_property("y"))
                ),
                _ => String::new(),
            };
            Value::string(&text)
        }),
    );
    set_identity(&value, name);
    value
}

fn transform_value(input: Value) -> Value {
    let components = Rc::new(input.iter().collect::<Vec<_>>());
    let mut properties = HashMap::from([
        ("length".into(), Value::Number(components.len() as f64)),
        ("is2D".into(), Value::Bool(true)),
    ]);
    for (index, component) in components.iter().enumerate() {
        properties.insert(index.to_string(), component.clone());
    }
    let value = Value::object(properties);
    let entries = Rc::clone(&components);
    value.set_property(
        "entries",
        Value::function(move |_, _| {
            Value::array(
                entries
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        Value::array(vec![Value::Number(index as f64), value.clone()])
                    })
                    .collect(),
            )
            .call_method("__w3cos_symbol_iterator", vec![])
        }),
    );
    let keys = Rc::clone(&components);
    value.set_property(
        "keys",
        Value::function(move |_, _| {
            Value::array(
                (0..keys.len())
                    .map(|index| Value::Number(index as f64))
                    .collect(),
            )
            .call_method("__w3cos_symbol_iterator", vec![])
        }),
    );
    let values = Rc::clone(&components);
    let values_method = Value::function(move |_, _| {
        Value::array(values.as_ref().clone()).call_method("__w3cos_symbol_iterator", vec![])
    });
    value.set_property("values", values_method.clone());
    value.set_property("__w3cos_symbol_iterator", values_method);
    let each = Rc::clone(&components);
    let each_value = value.clone();
    value.set_property(
        "forEach",
        Value::function(move |_, args| {
            let callback = args.first().cloned().unwrap_or(Value::Undefined);
            let this_arg = args.get(1).cloned().unwrap_or(Value::Undefined);
            if !callback.is_function() {
                w3cos_core::throw_value(type_error(
                    "CSSTransformValue.forEach requires a callback",
                ));
            }
            for (index, component) in each.iter().enumerate() {
                callback.call(
                    this_arg.clone(),
                    vec![
                        component.clone(),
                        Value::Number(index as f64),
                        each_value.clone(),
                    ],
                );
            }
            Value::Undefined
        }),
    );
    value.set_property(
        "toMatrix",
        Value::function(|_, _| {
            w3cos_core::class::construct(&crate::geometry_web::class("DOMMatrix"), vec![])
        }),
    );
    let components_for_string = Rc::clone(&components);
    value.set_property(
        "toString",
        Value::function(move |_, _| {
            Value::string(
                &components_for_string
                    .iter()
                    .map(serialize_value)
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }),
    );
    set_identity(&value, "CSSTransformValue");
    value
}

fn build_class(name: &'static str) -> Value {
    let class = match name {
        "CSSKeywordValue" => Value::function(|_, args| {
            keyword_value(args.first().cloned().unwrap_or(Value::Undefined))
        }),
        "CSSUnitValue" => Value::function(|_, args| {
            unit_value(
                args.first().map(Value::to_number).unwrap_or(f64::NAN),
                args.get(1).cloned().unwrap_or_default().to_js_string(),
            )
        }),
        "CSSMathSum" | "CSSMathProduct" | "CSSMathMin" | "CSSMathMax" | "CSSMathClamp" => {
            Value::function(move |_, args| math_value(name, args))
        }
        "CSSMathNegate" | "CSSMathInvert" => Value::function(move |_, args| {
            math_value(
                name,
                vec![args.first().cloned().unwrap_or(Value::Undefined)],
            )
        }),
        "CSSUnparsedValue" => Value::function(|_, args| {
            unparsed_value(args.first().cloned().unwrap_or(Value::Undefined))
        }),
        "CSSMatrixComponent" | "CSSPerspective" | "CSSRotate" | "CSSScale" | "CSSSkew"
        | "CSSSkewX" | "CSSSkewY" | "CSSTranslate" => {
            Value::function(move |_, args| transform_component(name, args))
        }
        "CSSTransformValue" => Value::function(|_, args| {
            transform_value(args.first().cloned().unwrap_or(Value::Undefined))
        }),
        "CSSPositionValue" => Value::function(|_, args| {
            let value = Value::object(HashMap::from([
                (
                    "x".into(),
                    args.first().cloned().unwrap_or(Value::Undefined),
                ),
                ("y".into(), args.get(1).cloned().unwrap_or(Value::Undefined)),
            ]));
            value.set_property(
                "toString",
                Value::function(|this, _| {
                    Value::string(&format!(
                        "{} {}",
                        serialize_value(&this.get_property("x")),
                        serialize_value(&this.get_property("y"))
                    ))
                }),
            );
            set_identity(&value, "CSSPositionValue");
            value
        }),
        "CSSVariableReferenceValue" => Value::function(|_, args| {
            let variable = args.first().cloned().unwrap_or_default().to_js_string();
            if !variable.starts_with("--") {
                w3cos_core::throw_value(type_error("CSS variable names must start with --"));
            }
            let value = Value::object(HashMap::from([
                ("variable".into(), Value::string(&variable)),
                (
                    "fallback".into(),
                    args.get(1).cloned().unwrap_or(Value::Null),
                ),
            ]));
            value.set_property(
                "toString",
                Value::function(|this, _| {
                    let variable = this.get_property("variable").to_js_string();
                    let fallback = this.get_property("fallback");
                    if fallback.is_null() || fallback.is_undefined() {
                        Value::string(&format!("var({variable})"))
                    } else {
                        Value::string(&format!("var({variable}, {})", serialize_value(&fallback)))
                    }
                }),
            );
            set_identity(&value, "CSSVariableReferenceValue");
            value
        }),
        _ => Value::function(move |_, _| {
            w3cos_core::throw_value(type_error(&format!("Illegal constructor: {name}")))
        }),
    };
    class.set_property("name", Value::string(name));
    let prototype = Value::object(HashMap::new());
    prototype.set_property("constructor", class.clone());
    class.set_property("prototype", prototype);
    class
}

fn install(name: &'static str, class_value: &Value) {
    let prototype = class_value.get_property("prototype");
    let parent = match name {
        "CSSKeywordValue"
        | "CSSNumericValue"
        | "CSSUnparsedValue"
        | "CSSVariableReferenceValue" => Some("CSSStyleValue"),
        "CSSUnitValue" | "CSSMathValue" => Some("CSSNumericValue"),
        "CSSMathSum" | "CSSMathProduct" | "CSSMathNegate" | "CSSMathInvert" | "CSSMathMin"
        | "CSSMathMax" | "CSSMathClamp" => Some("CSSMathValue"),
        "CSSPositionValue" | "CSSTransformValue" | "CSSImageValue" => Some("CSSStyleValue"),
        "CSSMatrixComponent" | "CSSPerspective" | "CSSRotate" | "CSSScale" | "CSSSkew"
        | "CSSSkewX" | "CSSSkewY" | "CSSTranslate" => Some("CSSTransformComponent"),
        "StylePropertyMap" => Some("StylePropertyMapReadOnly"),
        _ => None,
    };
    if let Some(parent) = parent {
        w3cos_core::class::set_prototype_of(&prototype, &class(parent).get_property("prototype"));
    }
    if name == "CSSStyleValue" {
        prototype.set_property("toString", Value::Undefined);
        for method in ["parse", "parseAll"] {
            class_value.set_property(
                method,
                Value::function(move |_, args| {
                    let parsed =
                        parse_style_value(&args.get(1).cloned().unwrap_or_default().to_js_string());
                    if method == "parseAll" {
                        Value::array(vec![parsed])
                    } else {
                        parsed
                    }
                }),
            );
        }
    }
    if name == "CSSNumericValue" {
        class_value.set_property(
            "parse",
            Value::function(|_, args| {
                parse_style_value(&args.first().cloned().unwrap_or_default().to_js_string())
            }),
        );
        prototype.set_property("add", Value::function(|this, args| numeric_add(this, args)));
        prototype.set_property("mul", Value::function(|this, args| numeric_mul(this, args)));
        prototype.set_property(
            "min",
            Value::function(|this, args| numeric_min_max(this, args, "CSSMathMin", true)),
        );
        prototype.set_property(
            "max",
            Value::function(|this, args| numeric_min_max(this, args, "CSSMathMax", false)),
        );
        prototype.set_property(
            "sub",
            Value::function(|this, args| {
                numeric_add(this, args.into_iter().map(negate_numeric).collect())
            }),
        );
        prototype.set_property(
            "div",
            Value::function(|this, args| {
                numeric_mul(this, args.into_iter().map(invert_numeric).collect())
            }),
        );
        prototype.set_property(
            "equals",
            Value::function(|this, args| {
                Value::Bool(
                    args.iter().all(|value| {
                        equal_numeric_values(&this, &rectify_numberish(value.clone()))
                    }),
                )
            }),
        );
        prototype.set_property(
            "to",
            Value::function(|this, args| {
                numeric_to(
                    this,
                    args.first().cloned().unwrap_or_default().to_js_string(),
                )
            }),
        );
        prototype.set_property("toSum", Value::function(numeric_to_sum));
        prototype.set_property(
            "type",
            Value::function(|_, _| Value::object(HashMap::new())),
        );
    }
    let members = match name {
        "CSSKeywordValue" => "value",
        "CSSUnitValue" => "unit value",
        "CSSMathValue" => "operator",
        "CSSMathSum" | "CSSMathProduct" | "CSSMathMin" | "CSSMathMax" => "values",
        "CSSMathNegate" | "CSSMathInvert" => "value",
        "CSSMathClamp" => "lower upper value",
        "CSSNumericArray" | "CSSUnparsedValue" => "entries forEach keys length values",
        "CSSVariableReferenceValue" => "fallback variable",
        "CSSPositionValue" => "x y",
        "CSSTransformComponent" => "is2D toMatrix toString",
        "CSSMatrixComponent" => "matrix",
        "CSSPerspective" => "length",
        "CSSRotate" => "angle x y z",
        "CSSScale" => "x y z",
        "CSSSkew" => "ax ay",
        "CSSSkewX" => "ax",
        "CSSSkewY" => "ay",
        "CSSTranslate" => "x y z",
        "CSSTransformValue" => "entries forEach is2D keys length toMatrix values",
        "StylePropertyMapReadOnly" => "entries forEach get getAll has keys size values",
        "StylePropertyMap" => "append clear delete set",
        _ => "",
    };
    for member in members.split_whitespace() {
        prototype.set_property(member, Value::Undefined);
    }
}

pub fn class(name: &str) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let Some(name) = CLASS_NAMES
            .iter()
            .copied()
            .find(|candidate| candidate == &name)
        else {
            return Value::Undefined;
        };
        let class_value = build_class(name);
        classes
            .borrow_mut()
            .insert(name.to_string(), class_value.clone());
        install(name, &class_value);
        class_value
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_values_parse_and_serialize() {
        let px = w3cos_core::class::construct(
            &class("CSSUnitValue"),
            vec![Value::Number(12.0), Value::string("px")],
        );
        assert_eq!(serialize_value(&px), "12px");
        let sum = w3cos_core::class::construct(
            &class("CSSMathSum"),
            vec![px, unit_value(3.0, "px".into())],
        );
        assert_eq!(serialize_value(&sum), "calc(12px + 3px)");
        assert_eq!(
            serialize_value(
                &unit_value(2.0, "px".into())
                    .call_method("mul", vec![unit_value(4.0, "px".into())],)
            ),
            "calc(2px * 4px)"
        );
        let parsed = class("CSSNumericValue").call_method("parse", vec![Value::string("2rem")]);
        assert_eq!(serialize_value(&parsed), "2rem");
    }

    fn u(value: f64, unit: &str) -> Value {
        unit_value(value, unit.into())
    }

    fn to_unit(value: &Value, unit: &str) -> Value {
        value.call_method("to", vec![Value::string(unit)])
    }

    fn to_sum(value: &Value, units: &[&str]) -> Value {
        value.call_method(
            "toSum",
            units.iter().map(|unit| Value::string(unit)).collect(),
        )
    }

    fn assert_unit(value: &Value, expected: f64, unit: &str) {
        assert!(
            is_instance(value, "CSSUnitValue"),
            "expected CSSUnitValue, got {}",
            serialize_value(value)
        );
        assert_eq!(value.get_property("unit").to_js_string(), unit);
        let actual = value.get_property("value").to_number();
        assert!(
            (actual - expected).abs() <= expected.abs() * 1e-12 + 1e-12,
            "{actual} {unit} != {expected} {unit}"
        );
    }

    fn thrown_name(run: impl FnOnce() -> Value) -> String {
        w3cos_core::catch_js(run)
            .expect_err("expected TypeError")
            .get_property("name")
            .to_js_string()
    }

    fn sum_term(sum: &Value, index: usize) -> Value {
        assert!(is_instance(sum, "CSSMathSum"));
        sum.get_property("values").get_property(&index.to_string())
    }

    #[test]
    fn unit_value_to_converts_all_absolute_dimensions() {
        assert_unit(&to_unit(&u(1.0, "in"), "px"), 96.0, "px");
        assert_unit(&to_unit(&u(96.0, "px"), "in"), 1.0, "in");
        assert_unit(&to_unit(&u(2.54, "cm"), "px"), 96.0, "px");
        assert_unit(&to_unit(&u(25.4, "mm"), "px"), 96.0, "px");
        assert_unit(&to_unit(&u(101.6, "Q"), "px"), 96.0, "px");
        assert_unit(&to_unit(&u(1.0, "q"), "Q"), 1.0, "Q");
        assert_unit(&to_unit(&u(1.0, "pc"), "px"), 16.0, "px");
        assert_unit(&to_unit(&u(72.0, "pt"), "px"), 96.0, "px");
        assert_unit(&to_unit(&u(1.0, "PX"), "cm"), 2.54 / 96.0, "cm");

        assert_unit(&to_unit(&u(1.0, "turn"), "deg"), 360.0, "deg");
        assert_unit(&to_unit(&u(400.0, "grad"), "deg"), 360.0, "deg");
        assert_unit(
            &to_unit(&u(1.0, "turn"), "rad"),
            std::f64::consts::TAU,
            "rad",
        );
        assert_unit(
            &to_unit(&u(std::f64::consts::PI, "rad"), "deg"),
            180.0,
            "deg",
        );

        assert_unit(&to_unit(&u(1.0, "s"), "ms"), 1000.0, "ms");
        assert_unit(&to_unit(&u(2500.0, "ms"), "s"), 2.5, "s");

        assert_unit(&to_unit(&u(1.0, "kHz"), "Hz"), 1000.0, "Hz");
        assert_unit(&to_unit(&u(1.0, "khz"), "hz"), 1000.0, "Hz");
        assert_unit(&to_unit(&u(2000.0, "Hz"), "kHz"), 2.0, "kHz");

        assert_unit(&to_unit(&u(96.0, "dpi"), "dppx"), 1.0, "dppx");
        assert_unit(&to_unit(&u(1.0, "dppx"), "x"), 1.0, "x");
        assert_unit(&to_unit(&u(1.0, "x"), "dpi"), 96.0, "dpi");
        assert_unit(&to_unit(&u(96.0 / 2.54, "dpcm"), "dppx"), 1.0, "dppx");

        assert_unit(&to_unit(&u(4.0, "number"), "number"), 4.0, "number");
        assert_unit(&to_unit(&u(25.0, "percent"), "percent"), 25.0, "percent");
        assert_unit(&to_unit(&u(25.0, "%"), "percent"), 25.0, "percent");
        assert_unit(&to_unit(&u(2.0, "em"), "em"), 2.0, "em");
        assert_unit(&to_unit(&u(2.0, "EM"), "em"), 2.0, "em");
    }

    #[test]
    fn math_values_to_and_to_sum_convert_compatible_units() {
        let sum = u(10.0, "px").call_method("add", vec![u(1.0, "in")]);
        assert!(is_instance(&sum, "CSSMathSum"));
        assert_unit(&to_unit(&sum, "px"), 106.0, "px");
        let summed = to_sum(&sum, &["px"]);
        assert_unit(&sum_term(&summed, 0), 106.0, "px");

        let product = w3cos_core::class::construct(
            &class("CSSMathProduct"),
            vec![u(10.0, "px"), u(2.0, "number")],
        );
        assert_unit(&to_unit(&product, "px"), 20.0, "px");
        assert_unit(&sum_term(&to_sum(&product, &["px"]), 0), 20.0, "px");

        let negated = w3cos_core::class::construct(&class("CSSMathNegate"), vec![u(1.0, "in")]);
        assert_unit(&to_unit(&negated, "px"), -96.0, "px");
        assert_unit(&sum_term(&to_sum(&negated, &["px"]), 0), -96.0, "px");

        let min = u(10.0, "px").call_method("min", vec![u(1.0, "in")]);
        assert!(is_instance(&min, "CSSMathMin"));
        assert_unit(&to_unit(&min, "px"), 10.0, "px");
        assert_unit(&sum_term(&to_sum(&min, &["in"]), 0), 10.0 / 96.0, "in");

        let max = u(10.0, "px").call_method("max", vec![u(1.0, "in")]);
        assert!(is_instance(&max, "CSSMathMax"));
        assert_unit(&to_unit(&max, "px"), 96.0, "px");
        assert_unit(&sum_term(&to_sum(&max, &["px"]), 0), 96.0, "px");

        let clamp = w3cos_core::class::construct(
            &class("CSSMathClamp"),
            vec![u(0.0, "px"), u(1.0, "in"), u(50.0, "px")],
        );
        assert_unit(&to_unit(&clamp, "px"), 50.0, "px");

        let mixed = u(10.0, "px").call_method("add", vec![u(2.0, "em")]);
        let mixed_sum = to_sum(&mixed, &["px", "em"]);
        assert_unit(&sum_term(&mixed_sum, 0), 10.0, "px");
        assert_unit(&sum_term(&mixed_sum, 1), 2.0, "em");

        assert!(
            u(1.0, "in")
                .call_method("equals", vec![u(96.0, "px")])
                .to_bool()
        );
        assert_unit(
            &u(10.0, "px")
                .call_method("add", vec![u(1.0, "in")])
                .call_method("to", vec![Value::string("px")]),
            106.0,
            "px",
        );
        assert_unit(
            &u(106.0, "px")
                .call_method("sub", vec![u(1.0, "in")])
                .call_method("to", vec![Value::string("px")]),
            10.0,
            "px",
        );
        assert_unit(
            &u(10.0, "px").call_method("mul", vec![Value::Number(2.0)]),
            20.0,
            "px",
        );
        assert_unit(
            &u(10.0, "px").call_method("div", vec![Value::Number(2.0)]),
            5.0,
            "px",
        );
    }

    #[test]
    fn to_and_to_sum_reject_incompatible_relative_and_unknown_units() {
        assert_eq!(thrown_name(|| to_unit(&u(2.0, "em"), "px")), "TypeError");
        assert_eq!(thrown_name(|| to_unit(&u(10.0, "px"), "%")), "TypeError");
        assert_eq!(thrown_name(|| to_unit(&u(10.0, "px"), "deg")), "TypeError");
        assert_eq!(thrown_name(|| to_unit(&u(10.0, "px"), "foo")), "TypeError");
        assert_eq!(thrown_name(|| to_unit(&u(1.0, "s"), "Hz")), "TypeError");
        assert_eq!(
            thrown_name(|| {
                u(10.0, "px")
                    .call_method("add", vec![u(2.0, "em")])
                    .call_method("to", vec![Value::string("px")])
            }),
            "TypeError"
        );
        assert_eq!(
            thrown_name(|| to_sum(
                &u(10.0, "px").call_method("add", vec![u(2.0, "em")]),
                &["px"]
            )),
            "TypeError"
        );
        assert_eq!(
            thrown_name(|| to_sum(&u(10.0, "px"), &["bogus"])),
            "TypeError"
        );
        assert_eq!(
            thrown_name(|| u(10.0, "px").call_method("add", vec![u(45.0, "deg")])),
            "TypeError"
        );
    }
}
