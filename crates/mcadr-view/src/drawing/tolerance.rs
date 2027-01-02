//! UI editor for dimension limit deviations/fits and the general tolerance record
//! (GOST 2.307-2011, cl. 6.1-6.12, stage 7.3 / D520).

use mcadr_drawing::sheet::ToleranceStyle;
use mcadr_drawing::tolerance::{
    AngularDeviation, AngularUnit, DimensionTolerance, FitDisplayMode, FitKind, FitPart, FitSide, GeneralTolerance, GeneralToleranceClass,
    GeneralToleranceForm, LimitBound, compute_fit, format_deviations, is_gost_6636_normal, lookup_tolerance_field,
};

use crate::i18n::I18n;

use super::DrawingAnnotation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToleranceMode {
    None,
    Symmetric,
    Limits,
    Angular,
    Field,
    Fit,
    LimitBound,
}

impl ToleranceMode {
    const ALL: [Self; 7] = [Self::None, Self::Symmetric, Self::Limits, Self::Angular, Self::Field, Self::Fit, Self::LimitBound];

    fn label(self, lang: &I18n) -> &str {
        match self {
            Self::None => lang.t("drawing-tolerance-mode-none", "None"),
            Self::Symmetric => lang.t("drawing-tolerance-mode-symmetric", "Symmetric ±"),
            Self::Limits => lang.t("drawing-tolerance-mode-limits", "Limit deviations (upper/lower)"),
            Self::Angular => lang.t("drawing-tolerance-mode-angular", "Angular (degrees / minutes / seconds)"),
            Self::Field => lang.t("drawing-tolerance-mode-field", "Tolerance field"),
            Self::Fit => lang.t("drawing-tolerance-mode-fit", "Fit in assembly"),
            Self::LimitBound => lang.t("drawing-tolerance-mode-bound", "Limit (max / min)"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FitModeChoice {
    FractionFields,
    LinearFields,
    FractionNumeric,
    FractionCombined,
    SinglePart,
}

impl FitModeChoice {
    fn label(self, lang: &I18n) -> &str {
        match self {
            Self::FractionFields => lang.t("drawing-tolerance-fit-fraction-fields", "Fraction of fields"),
            Self::LinearFields => lang.t("drawing-tolerance-fit-linear-fields", "Fields in line"),
            Self::FractionNumeric => lang.t("drawing-tolerance-fit-fraction-numeric", "Fraction of numbers"),
            Self::FractionCombined => lang.t("drawing-tolerance-fit-fraction-combined", "Combined fraction"),
            Self::SinglePart => lang.t("drawing-tolerance-fit-single-part", "One part + position"),
        }
    }
}

/// Editable draft of one dimension's structured tolerance/fit.
pub(crate) struct DimensionToleranceDraft {
    pub(crate) is_angular: bool,
    pub(crate) nominal_mm: Option<f64>,
    mode: ToleranceMode,
    dependent_mmc: bool,
    symmetric_value: String,
    upper_mm: String,
    lower_mm: String,
    angular_symmetric: bool,
    angular_value: String,
    angular_upper: String,
    angular_lower: String,
    angular_value_unit: AngularUnit,
    angular_upper_unit: AngularUnit,
    angular_lower_unit: AngularUnit,
    field: String,
    show_numeric_in_parens: bool,
    letter_nominal: bool,
    ledge: bool,
    field_upper: String,
    field_lower: String,
    fit_hole_field: String,
    fit_hole_upper: String,
    fit_hole_lower: String,
    fit_shaft_field: String,
    fit_shaft_upper: String,
    fit_shaft_lower: String,
    fit_mode: FitModeChoice,
    fit_side: FitSide,
    fit_pos_label: String,
    bound: LimitBound,
    error: Option<&'static str>,
}

fn parse_mm(text: &str, key: &'static str) -> Result<f64, &'static str> {
    let normalized = text.trim().replace(',', ".");
    let value: f64 = normalized.parse().map_err(|_| key)?;
    value.is_finite().then_some(value).ok_or(key)
}

fn parse_optional_mm(text: &str, key: &'static str) -> Result<Option<f64>, &'static str> {
    if text.trim().is_empty() { Ok(None) } else { parse_mm(text, key).map(Some) }
}

fn format_mm(value: f64) -> String {
    mcadr_bends::format_gost_number(value)
}

fn error_text<'a>(lang: &'a I18n, key: &'static str) -> &'a str {
    match key {
        "drawing-tolerance-invalid-number" => lang.t("drawing-tolerance-invalid-number", "Enter a valid number"),
        "drawing-tolerance-inverted-limits" => lang.t("drawing-tolerance-inverted-limits", "The upper deviation must not be below the lower one"),
        "drawing-tolerance-field-empty" => lang.t("drawing-tolerance-field-empty", "Enter a tolerance field, e.g. H7"),
        "drawing-tolerance-fit-incomplete" => {
            lang.t("drawing-tolerance-fit-incomplete", "Specify a field or both numerical deviations for a fit part")
        }
        "drawing-tolerance-angular-only-numeric" => lang.t(
            "drawing-tolerance-angular-only-numeric",
            "Angular dimensions accept only numerical deviations (degrees, minutes, seconds), GOST 2.307-2011 cl. 6.5",
        ),
        _ => lang.t("drawing-tolerance-invalid-value", "Invalid tolerance value"),
    }
}

impl DimensionToleranceDraft {
    pub(crate) fn new(original: Option<&DimensionTolerance>, nominal_mm: Option<f64>, is_angular: bool) -> Self {
        let mut draft = Self {
            is_angular,
            nominal_mm,
            mode: if is_angular { ToleranceMode::Angular } else { ToleranceMode::None },
            dependent_mmc: false,
            symmetric_value: "0,1".into(),
            upper_mm: "0,1".into(),
            lower_mm: "0".into(),
            angular_symmetric: true,
            angular_value: "5".into(),
            angular_upper: "5".into(),
            angular_lower: "-5".into(),
            angular_value_unit: AngularUnit::Degree,
            angular_upper_unit: AngularUnit::Degree,
            angular_lower_unit: AngularUnit::Degree,
            field: "H7".into(),
            show_numeric_in_parens: false,
            letter_nominal: false,
            ledge: false,
            field_upper: String::new(),
            field_lower: String::new(),
            fit_hole_field: "H7".into(),
            fit_hole_upper: String::new(),
            fit_hole_lower: String::new(),
            fit_shaft_field: "h6".into(),
            fit_shaft_upper: String::new(),
            fit_shaft_lower: String::new(),
            fit_mode: FitModeChoice::FractionFields,
            fit_side: FitSide::Hole,
            fit_pos_label: String::new(),
            bound: LimitBound::Max,
            error: None,
        };
        let Some(tolerance) = original else { return draft };
        draft.dependent_mmc = tolerance.dependent_mmc();
        match tolerance {
            DimensionTolerance::Symmetric { value_mm, .. } => {
                draft.mode = ToleranceMode::Symmetric;
                draft.symmetric_value = format_mm(*value_mm);
            }
            DimensionTolerance::Limits { upper_mm, lower_mm, .. } => {
                draft.mode = ToleranceMode::Limits;
                draft.upper_mm = format_mm(*upper_mm);
                draft.lower_mm = format_mm(*lower_mm);
            }
            DimensionTolerance::Angular { symmetric, upper, lower, .. } => {
                draft.mode = ToleranceMode::Angular;
                if let Some(symmetric) = symmetric {
                    draft.angular_symmetric = true;
                    draft.angular_value = format_mm(symmetric.value);
                    draft.angular_value_unit = symmetric.unit;
                } else if let (Some(upper), Some(lower)) = (upper, lower) {
                    draft.angular_symmetric = false;
                    draft.angular_upper = format_mm(upper.value);
                    draft.angular_upper_unit = upper.unit;
                    draft.angular_lower = format_mm(lower.value);
                    draft.angular_lower_unit = lower.unit;
                }
            }
            DimensionTolerance::Field { field, show_numeric_in_parens, letter_nominal, upper_mm, lower_mm, ledge, .. } => {
                draft.mode = ToleranceMode::Field;
                draft.field = field.clone();
                draft.show_numeric_in_parens = *show_numeric_in_parens;
                draft.letter_nominal = *letter_nominal;
                draft.ledge = *ledge;
                draft.field_upper = upper_mm.map(format_mm).unwrap_or_default();
                draft.field_lower = lower_mm.map(format_mm).unwrap_or_default();
            }
            DimensionTolerance::Fit { hole, shaft, mode, .. } => {
                draft.mode = ToleranceMode::Fit;
                draft.fit_hole_field = hole.field.clone().unwrap_or_default();
                draft.fit_hole_upper = hole.upper_mm.map(format_mm).unwrap_or_default();
                draft.fit_hole_lower = hole.lower_mm.map(format_mm).unwrap_or_default();
                draft.fit_shaft_field = shaft.field.clone().unwrap_or_default();
                draft.fit_shaft_upper = shaft.upper_mm.map(format_mm).unwrap_or_default();
                draft.fit_shaft_lower = shaft.lower_mm.map(format_mm).unwrap_or_default();
                match mode {
                    FitDisplayMode::FractionFields => draft.fit_mode = FitModeChoice::FractionFields,
                    FitDisplayMode::LinearFields => draft.fit_mode = FitModeChoice::LinearFields,
                    FitDisplayMode::FractionNumeric => draft.fit_mode = FitModeChoice::FractionNumeric,
                    FitDisplayMode::FractionCombined => draft.fit_mode = FitModeChoice::FractionCombined,
                    FitDisplayMode::SinglePart { side, pos_label } => {
                        draft.fit_mode = FitModeChoice::SinglePart;
                        draft.fit_side = *side;
                        draft.fit_pos_label = pos_label.clone().unwrap_or_default();
                    }
                }
            }
            DimensionTolerance::LimitBound { bound, .. } => {
                draft.mode = ToleranceMode::LimitBound;
                draft.bound = *bound;
            }
        }
        if draft.is_angular && !matches!(draft.mode, ToleranceMode::None | ToleranceMode::Angular) {
            draft.mode = ToleranceMode::Angular;
        }
        draft
    }

    fn tolerance(&self) -> Result<Option<DimensionTolerance>, &'static str> {
        if self.is_angular && !matches!(self.mode, ToleranceMode::None | ToleranceMode::Angular) {
            return Err("drawing-tolerance-angular-only-numeric");
        }
        let dependent_mmc = self.dependent_mmc;
        match self.mode {
            ToleranceMode::None => Ok(None),
            ToleranceMode::Symmetric => {
                let value_mm = parse_mm(&self.symmetric_value, "drawing-tolerance-invalid-number")?;
                if value_mm < 0.0 {
                    return Err("drawing-tolerance-invalid-number");
                }
                Ok(Some(DimensionTolerance::Symmetric { value_mm, dependent_mmc }))
            }
            ToleranceMode::Limits => {
                let upper_mm = parse_mm(&self.upper_mm, "drawing-tolerance-invalid-number")?;
                let lower_mm = parse_mm(&self.lower_mm, "drawing-tolerance-invalid-number")?;
                if upper_mm < lower_mm {
                    return Err("drawing-tolerance-inverted-limits");
                }
                Ok(Some(DimensionTolerance::Limits { upper_mm, lower_mm, dependent_mmc }))
            }
            ToleranceMode::Angular => {
                if self.angular_symmetric {
                    let value = parse_mm(&self.angular_value, "drawing-tolerance-invalid-number")?;
                    Ok(Some(DimensionTolerance::Angular {
                        symmetric: Some(AngularDeviation::new(value.abs(), self.angular_value_unit)),
                        upper: None,
                        lower: None,
                        dependent_mmc,
                    }))
                } else {
                    let upper = AngularDeviation::new(parse_mm(&self.angular_upper, "drawing-tolerance-invalid-number")?, self.angular_upper_unit);
                    let lower = AngularDeviation::new(parse_mm(&self.angular_lower, "drawing-tolerance-invalid-number")?, self.angular_lower_unit);
                    if upper.degrees() < lower.degrees() {
                        return Err("drawing-tolerance-inverted-limits");
                    }
                    Ok(Some(DimensionTolerance::Angular { symmetric: None, upper: Some(upper), lower: Some(lower), dependent_mmc }))
                }
            }
            ToleranceMode::Field => {
                let field = self.field.trim().to_owned();
                if field.is_empty() {
                    return Err("drawing-tolerance-field-empty");
                }
                let upper_mm = parse_optional_mm(&self.field_upper, "drawing-tolerance-invalid-number")?;
                let lower_mm = parse_optional_mm(&self.field_lower, "drawing-tolerance-invalid-number")?;
                if let (Some(upper), Some(lower)) = (upper_mm, lower_mm)
                    && upper < lower
                {
                    return Err("drawing-tolerance-inverted-limits");
                }
                Ok(Some(DimensionTolerance::Field {
                    field,
                    show_numeric_in_parens: self.show_numeric_in_parens,
                    letter_nominal: self.letter_nominal,
                    upper_mm,
                    lower_mm,
                    ledge: self.ledge,
                    dependent_mmc,
                }))
            }
            ToleranceMode::Fit => {
                let part = |field: &str, upper: &str, lower: &str| -> Result<FitPart, &'static str> {
                    let field = field.trim();
                    let upper_mm = parse_optional_mm(upper, "drawing-tolerance-invalid-number")?;
                    let lower_mm = parse_optional_mm(lower, "drawing-tolerance-invalid-number")?;
                    if let (Some(u), Some(l)) = (upper_mm, lower_mm)
                        && u < l
                    {
                        return Err("drawing-tolerance-inverted-limits");
                    }
                    if field.is_empty() && !(upper_mm.is_some() && lower_mm.is_some()) {
                        return Err("drawing-tolerance-fit-incomplete");
                    }
                    Ok(FitPart { field: (!field.is_empty()).then(|| field.to_owned()), upper_mm, lower_mm })
                };
                let hole = part(&self.fit_hole_field, &self.fit_hole_upper, &self.fit_hole_lower)?;
                let shaft = part(&self.fit_shaft_field, &self.fit_shaft_upper, &self.fit_shaft_lower)?;
                let mode = match self.fit_mode {
                    FitModeChoice::FractionFields => FitDisplayMode::FractionFields,
                    FitModeChoice::LinearFields => FitDisplayMode::LinearFields,
                    FitModeChoice::FractionNumeric => FitDisplayMode::FractionNumeric,
                    FitModeChoice::FractionCombined => FitDisplayMode::FractionCombined,
                    FitModeChoice::SinglePart => FitDisplayMode::SinglePart {
                        side: self.fit_side,
                        pos_label: (!self.fit_pos_label.trim().is_empty()).then(|| self.fit_pos_label.trim().to_owned()),
                    },
                };
                Ok(Some(DimensionTolerance::Fit { hole, shaft, mode, dependent_mmc }))
            }
            ToleranceMode::LimitBound => Ok(Some(DimensionTolerance::LimitBound { bound: self.bound, dependent_mmc })),
        }
    }

    pub(crate) fn build(&self) -> Result<Option<DimensionTolerance>, &'static str> {
        let value = self.tolerance()?;
        if let Some(value) = &value
            && !value.is_valid()
        {
            return Err("drawing-tolerance-invalid-value");
        }
        Ok(value)
    }

    pub(crate) fn validation_error(&self) -> Option<&'static str> {
        self.build().err()
    }

    /// Full editor section shown inside the dimension inline editor (D520).
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        ui.separator();
        ui.label(egui::RichText::new(lang.t("drawing-tolerance-section", "Tolerance & fit")).strong());
        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-tolerance-mode", "Mode"));
            egui::ComboBox::from_id_salt("dimension-tolerance-mode").width(170.0).selected_text(self.mode.label(lang)).show_ui(ui, |ui| {
                for mode in ToleranceMode::ALL {
                    let allowed = !self.is_angular || matches!(mode, ToleranceMode::None | ToleranceMode::Angular);
                    let label = mode.label(lang);
                    if ui
                        .add_enabled(allowed, egui::Button::selectable(self.mode == mode, label))
                        .on_disabled_hover_text(lang.t(
                            "drawing-tolerance-angular-only-numeric",
                            "Angular dimensions accept only numerical deviations (degrees, minutes, seconds), GOST 2.307-2011 cl. 6.5",
                        ))
                        .clicked()
                    {
                        self.mode = mode;
                    }
                }
            });
            if self.is_angular {
                ui.weak(lang.t("drawing-tolerance-angular-hint", "Only numeric deviations for angles (cl. 6.5)"));
            }
        });
        if self.mode != ToleranceMode::None {
            ui.checkbox(&mut self.dependent_mmc, lang.t("drawing-tolerance-dependent-mmc", "Dependent tolerance M (cl. 6.12)"));
        }
        match self.mode {
            ToleranceMode::None => {}
            ToleranceMode::Symmetric => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-tolerance-symmetric", "±, mm"));
                    ui.add(egui::TextEdit::singleline(&mut self.symmetric_value).id_salt("di-tol-symmetric").desired_width(64.0));
                });
            }
            ToleranceMode::Limits => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-tolerance-upper", "Upper, mm"));
                    ui.add(egui::TextEdit::singleline(&mut self.upper_mm).id_salt("di-tol-upper").desired_width(64.0));
                    ui.label(lang.t("drawing-tolerance-lower", "Lower, mm"));
                    ui.add(egui::TextEdit::singleline(&mut self.lower_mm).id_salt("di-tol-lower").desired_width(64.0));
                });
                ui.weak(lang.t("drawing-tolerance-zero-hint", "A zero deviation is not written on the drawing (cl. 6.6)"));
            }
            ToleranceMode::Angular => {
                ui.checkbox(&mut self.angular_symmetric, lang.t("drawing-tolerance-angular-symmetric", "Symmetric ±"));
                ui.horizontal_wrapped(|ui| {
                    if self.angular_symmetric {
                        ui.label("±");
                        ui.add(egui::TextEdit::singleline(&mut self.angular_value).id_salt("di-tol-ang-value").desired_width(58.0));
                        angular_unit_combo(ui, "di-tol-ang-unit", &mut self.angular_value_unit);
                    } else {
                        ui.label(lang.t("drawing-tolerance-upper", "Upper, mm"));
                        ui.add(egui::TextEdit::singleline(&mut self.angular_upper).id_salt("di-tol-ang-upper").desired_width(58.0));
                        angular_unit_combo(ui, "di-tol-ang-upper-unit", &mut self.angular_upper_unit);
                        ui.label(lang.t("drawing-tolerance-lower", "Lower, mm"));
                        ui.add(egui::TextEdit::singleline(&mut self.angular_lower).id_salt("di-tol-ang-lower").desired_width(58.0));
                        angular_unit_combo(ui, "di-tol-ang-lower-unit", &mut self.angular_lower_unit);
                    }
                });
            }
            ToleranceMode::Field => self.show_field(ui, lang),
            ToleranceMode::Fit => self.show_fit(ui, lang),
            ToleranceMode::LimitBound => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-tolerance-bound", "Bound after nominal"));
                    egui::ComboBox::from_id_salt("di-tol-bound").selected_text(self.bound.as_str()).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.bound, LimitBound::Max, "max");
                        ui.selectable_value(&mut self.bound, LimitBound::Min, "min");
                    });
                });
            }
        }
        self.error = self.validation_error();
        if let Some(key) = self.error {
            ui.colored_label(ui.visuals().error_fg_color, error_text(lang, key));
        }
    }

    fn show_field(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-tolerance-field", "Field"));
            ui.add(egui::TextEdit::singleline(&mut self.field).id_salt("di-tol-field").desired_width(64.0).hint_text("H7"));
            egui::ComboBox::from_id_salt("di-tol-field-preset")
                .width(76.0)
                .selected_text(lang.t("drawing-tolerance-field-choose", "Choose…"))
                .show_ui(ui, |ui| {
                    for preset in ["H6", "H7", "H11", "h6", "h9", "h14", "e8", "js7", "D10", "d11"] {
                        if ui.selectable_label(self.field == preset, preset).clicked() {
                            self.field = preset.to_owned();
                        }
                    }
                });
        });
        let field = self.field.trim();
        if let Some(nominal) = self.nominal_mm {
            if field.is_empty() {
                ui.weak(lang.t("drawing-tolerance-field-empty", "Enter a tolerance field, e.g. H7"));
            } else if let Some(resolved) = lookup_tolerance_field(nominal, field) {
                let deviations = format_deviations(resolved.upper_mm, resolved.lower_mm, ToleranceStyle::default());
                let upper = deviations.upper.or(deviations.symmetric.clone()).unwrap_or_else(|| "0".into());
                let lower = deviations.lower.unwrap_or_else(|| "0".into());
                ui.weak(format!(
                    "{}: {} {} · {} {}",
                    lang.t("drawing-tolerance-calculated", "Calculated deviations"),
                    lang.t("drawing-tolerance-upper", "Upper, mm"),
                    upper.trim_start_matches('+'),
                    lang.t("drawing-tolerance-lower", "Lower, mm"),
                    lower
                ));
                if !resolved.standard_25347 {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        lang.t("drawing-tolerance-nonstandard-field", "Field is not in GOST 25347: give numeric deviations in brackets (cl. 6.4b)"),
                    );
                }
            } else {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    lang.t("drawing-tolerance-field-unknown", "Field not found in GOST 25347: give numeric deviations in brackets (cl. 6.4b)"),
                );
            }
            if !is_gost_6636_normal(nominal) {
                ui.weak(
                    lang.t("drawing-tolerance-not-normal-size", "Nominal is outside GOST 6636 normal sizes: show numbers in brackets (cl. 6.4a)"),
                );
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.show_numeric_in_parens, lang.t("drawing-tolerance-show-parens", "Numbers in brackets"));
            ui.checkbox(&mut self.letter_nominal, lang.t("drawing-tolerance-letter-nominal", "Letter nominal (dash)"));
            ui.checkbox(&mut self.ledge, lang.t("drawing-tolerance-ledge", "Ledge (cl. 6.4c)"));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-tolerance-override-upper", "Override upper, mm"));
            ui.add(egui::TextEdit::singleline(&mut self.field_upper).id_salt("di-tol-field-upper").desired_width(58.0));
            ui.label(lang.t("drawing-tolerance-override-lower", "Override lower, mm"));
            ui.add(egui::TextEdit::singleline(&mut self.field_lower).id_salt("di-tol-field-lower").desired_width(58.0));
        });
    }

    fn show_fit(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        let fit_row = |ui: &mut egui::Ui, label: &str, field: &mut String, upper: &mut String, lower: &mut String, id: &str| {
            ui.horizontal_wrapped(|ui| {
                ui.label(label);
                ui.add(egui::TextEdit::singleline(field).id_salt(format!("{id}-field")).desired_width(54.0).hint_text("H7"));
                ui.label("↥");
                ui.add(egui::TextEdit::singleline(upper).id_salt(format!("{id}-upper")).desired_width(48.0));
                ui.label("↧");
                ui.add(egui::TextEdit::singleline(lower).id_salt(format!("{id}-lower")).desired_width(48.0));
            });
        };
        fit_row(
            ui,
            lang.t("drawing-tolerance-fit-hole", "Hole"),
            &mut self.fit_hole_field,
            &mut self.fit_hole_upper,
            &mut self.fit_hole_lower,
            "di-tol-fit-hole",
        );
        fit_row(
            ui,
            lang.t("drawing-tolerance-fit-shaft", "Shaft"),
            &mut self.fit_shaft_field,
            &mut self.fit_shaft_upper,
            &mut self.fit_shaft_lower,
            "di-tol-fit-shaft",
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-tolerance-fit-mode", "Fit notation"));
            egui::ComboBox::from_id_salt("di-tol-fit-mode").width(170.0).selected_text(self.fit_mode.label(lang)).show_ui(ui, |ui| {
                for mode in [
                    FitModeChoice::FractionFields,
                    FitModeChoice::LinearFields,
                    FitModeChoice::FractionNumeric,
                    FitModeChoice::FractionCombined,
                    FitModeChoice::SinglePart,
                ] {
                    ui.selectable_value(&mut self.fit_mode, mode, mode.label(lang));
                }
            });
        });
        if self.fit_mode == FitModeChoice::SinglePart {
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-tolerance-fit-part", "Part"));
                egui::ComboBox::from_id_salt("di-tol-fit-side")
                    .selected_text(match self.fit_side {
                        FitSide::Hole => lang.t("drawing-tolerance-fit-hole", "Hole"),
                        FitSide::Shaft => lang.t("drawing-tolerance-fit-shaft", "Shaft"),
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.fit_side, FitSide::Hole, lang.t("drawing-tolerance-fit-hole", "Hole"));
                        ui.selectable_value(&mut self.fit_side, FitSide::Shaft, lang.t("drawing-tolerance-fit-shaft", "Shaft"));
                    });
                ui.label(lang.t("drawing-tolerance-fit-pos", "Item"));
                ui.add(egui::TextEdit::singleline(&mut self.fit_pos_label).id_salt("di-tol-fit-pos").desired_width(48.0).hint_text("1"));
            });
        }
        if let Some(nominal) = self.nominal_mm {
            let hole = self.fit_hole_field.trim();
            let shaft = self.fit_shaft_field.trim();
            if let Some(summary) = (!hole.is_empty() && !shaft.is_empty()).then(|| compute_fit(nominal, hole, shaft)).flatten() {
                let kind = match summary.kind {
                    FitKind::Clearance => lang.t("drawing-tolerance-fit-clearance", "Clearance fit"),
                    FitKind::Transition => lang.t("drawing-tolerance-fit-transition", "Transition fit"),
                    FitKind::Interference => lang.t("drawing-tolerance-fit-interference", "Interference fit"),
                };
                ui.weak(format!(
                    "{}: {kind} · {}={:.3}, {}={:.3} · {}={:.3}, {}={:.3}",
                    lang.t("drawing-tolerance-fit-result", "Fit character"),
                    lang.t("drawing-tolerance-fit-min-clearance", "S min"),
                    summary.min_clearance_mm,
                    lang.t("drawing-tolerance-fit-max-clearance", "S max"),
                    summary.max_clearance_mm,
                    lang.t("drawing-tolerance-fit-min-interference", "N min"),
                    summary.min_interference_mm,
                    lang.t("drawing-tolerance-fit-max-interference", "N max"),
                    summary.max_interference_mm,
                ));
            } else {
                ui.weak(lang.t("drawing-tolerance-fit-no-data", "Enter hole and shaft fields to calculate clearance/interference"));
            }
        }
    }
}

fn angular_unit_combo(ui: &mut egui::Ui, id: &str, unit: &mut AngularUnit) {
    egui::ComboBox::from_id_salt(id).width(42.0).selected_text(unit.symbol()).show_ui(ui, |ui| {
        for value in [AngularUnit::Degree, AngularUnit::Minute, AngularUnit::Second] {
            ui.selectable_value(unit, value, value.symbol());
        }
    });
}

/// Applies a structured tolerance draft to a dimension annotation.
pub(crate) fn apply_tolerance_draft(annotation: &mut DrawingAnnotation, draft: Option<&DimensionToleranceDraft>) {
    if let Some(draft) = draft
        && let Ok(tolerance) = draft.build()
    {
        annotation.set_tolerance(tolerance);
    }
}

// ---------------------------------------------------------------------------
// General tolerance editor (cl. 6.1-6.2, table 1)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GeneralMode {
    ByGrades,
    ByClass,
    Custom,
}

pub(crate) enum GeneralToleranceEditorOutcome {
    Continue,
    Commit(Option<GeneralTolerance>),
    Cancel,
}

pub(crate) struct GeneralToleranceEditor {
    pub(crate) page_index: usize,
    mode: GeneralMode,
    hole_grade: u8,
    shaft_grade: u8,
    symmetric_grade: u8,
    round: bool,
    class: GeneralToleranceClass,
    form: GeneralToleranceForm,
    custom_text: String,
    had_value: bool,
    error: Option<&'static str>,
}

impl GeneralToleranceEditor {
    pub(crate) fn open(page_index: usize, current: Option<&GeneralTolerance>) -> Self {
        let had_value = current.is_some();
        let mut editor = Self {
            page_index,
            mode: GeneralMode::ByGrades,
            hole_grade: 14,
            shaft_grade: 14,
            symmetric_grade: 14,
            round: false,
            class: GeneralToleranceClass::Medium,
            form: GeneralToleranceForm::Reference,
            custom_text: "Общие допуски по ГОСТ 30893.1 — m".into(),
            had_value,
            error: None,
        };
        match current.cloned().unwrap_or_default() {
            GeneralTolerance::ByGrades { hole_grade, shaft_grade, symmetric_grade, round } => {
                editor.mode = GeneralMode::ByGrades;
                editor.hole_grade = hole_grade;
                editor.shaft_grade = shaft_grade;
                editor.symmetric_grade = symmetric_grade;
                editor.round = round;
            }
            GeneralTolerance::ByClass { class, form } => {
                editor.mode = GeneralMode::ByClass;
                editor.class = class;
                editor.form = form;
            }
            GeneralTolerance::Custom { text } => {
                editor.mode = GeneralMode::Custom;
                editor.custom_text = text;
            }
        }
        editor
    }

    pub(crate) fn draft(&self) -> GeneralTolerance {
        match self.mode {
            GeneralMode::ByGrades => GeneralTolerance::ByGrades {
                hole_grade: self.hole_grade,
                shaft_grade: self.shaft_grade,
                symmetric_grade: self.symmetric_grade,
                round: self.round,
            },
            GeneralMode::ByClass => GeneralTolerance::ByClass { class: self.class, form: self.form },
            GeneralMode::Custom => GeneralTolerance::Custom { text: self.custom_text.trim().to_owned() },
        }
    }

    fn validation_error(&self) -> Option<&'static str> {
        if self.draft().is_valid() { None } else { Some("drawing-tolerance-custom-empty") }
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, lang: &I18n) -> GeneralToleranceEditorOutcome {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return GeneralToleranceEditorOutcome::Cancel;
        }
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter)) {
            return if self.validation_error().is_none() {
                GeneralToleranceEditorOutcome::Commit(Some(self.draft()))
            } else {
                GeneralToleranceEditorOutcome::Continue
            };
        }
        let mut outcome = GeneralToleranceEditorOutcome::Continue;
        egui::Window::new(lang.t("drawing-general-tolerance-title", "General tolerance record (GOST 2.307, table 1)"))
            .id(egui::Id::new("drawing-general-tolerance-editor"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, [-12.0, 64.0])
            .show(ui.ctx(), |ui| {
                ui.label(lang.t("drawing-general-tolerance-mode", "Record type"));
                egui::ComboBox::from_id_salt("general-tolerance-mode")
                    .width(230.0)
                    .selected_text(match self.mode {
                        GeneralMode::ByGrades => lang.t("drawing-general-tolerance-grades", "By IT grades: H14, h14, ±IT14/2"),
                        GeneralMode::ByClass => lang.t("drawing-general-tolerance-class-mode", "Accuracy class GOST 30893.1 (f/m/c/v)"),
                        GeneralMode::Custom => lang.t("drawing-general-tolerance-custom", "Custom text"),
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.mode,
                            GeneralMode::ByGrades,
                            lang.t("drawing-general-tolerance-grades", "By IT grades: H14, h14, ±IT14/2"),
                        );
                        ui.selectable_value(
                            &mut self.mode,
                            GeneralMode::ByClass,
                            lang.t("drawing-general-tolerance-class-mode", "Accuracy class GOST 30893.1 (f/m/c/v)"),
                        );
                        ui.selectable_value(&mut self.mode, GeneralMode::Custom, lang.t("drawing-general-tolerance-custom", "Custom text"));
                    });
                match self.mode {
                    GeneralMode::ByGrades => {
                        egui::Grid::new("general-tolerance-grades").num_columns(4).spacing([6.0, 4.0]).show(ui, |ui| {
                            ui.label("H");
                            ui.add(egui::DragValue::new(&mut self.hole_grade).range(1..=18));
                            ui.label("h");
                            ui.add(egui::DragValue::new(&mut self.shaft_grade).range(1..=18));
                            ui.end_row();
                            ui.label("±IT/2");
                            ui.add(egui::DragValue::new(&mut self.symmetric_grade).range(1..=18));
                            ui.checkbox(&mut self.round, lang.t("drawing-general-tolerance-round", "With diameter sign"));
                            ui.end_row();
                        });
                    }
                    GeneralMode::ByClass => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(lang.t("drawing-general-tolerance-class", "Class"));
                            egui::ComboBox::from_id_salt("general-tolerance-class").selected_text(self.class.code()).show_ui(ui, |ui| {
                                for (class, label) in [
                                    (GeneralToleranceClass::Fine, "f (fine)"),
                                    (GeneralToleranceClass::Medium, "m (medium)"),
                                    (GeneralToleranceClass::Coarse, "c (coarse)"),
                                    (GeneralToleranceClass::VeryCoarse, "v (very coarse)"),
                                ] {
                                    ui.selectable_value(&mut self.class, class, label);
                                }
                            });
                            ui.label(lang.t("drawing-general-tolerance-form", "Form"));
                            egui::ComboBox::from_id_salt("general-tolerance-class-form")
                                .selected_text(match self.form {
                                    GeneralToleranceForm::Reference => lang.t("drawing-general-tolerance-form-ref", "GOST 30893.1 reference"),
                                    GeneralToleranceForm::Symbols => lang.t("drawing-general-tolerance-form-symbols", "+t2, -t2, ±t2/2"),
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.form,
                                        GeneralToleranceForm::Reference,
                                        lang.t("drawing-general-tolerance-form-ref", "GOST 30893.1 reference"),
                                    );
                                    ui.selectable_value(
                                        &mut self.form,
                                        GeneralToleranceForm::Symbols,
                                        lang.t("drawing-general-tolerance-form-symbols", "+t2, -t2, ±t2/2"),
                                    );
                                });
                        });
                    }
                    GeneralMode::Custom => {
                        ui.add(egui::TextEdit::singleline(&mut self.custom_text).desired_width(300.0));
                    }
                }
                ui.separator();
                let preview = self.draft().record_text();
                ui.label(lang.t("drawing-general-tolerance-preview", "Technical requirements line"));
                ui.weak(preview);
                self.error = self.validation_error();
                if let Some(key) = self.error {
                    let text = match key {
                        "drawing-tolerance-custom-empty" => lang.t("drawing-tolerance-custom-empty", "Enter a non-empty general tolerance record"),
                        _ => error_text(lang, key),
                    };
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(self.error.is_none(), egui::Button::new(lang.t("drawing-apply", "Apply"))).clicked() {
                        outcome = GeneralToleranceEditorOutcome::Commit(Some(self.draft()));
                    }
                    if self.had_value && ui.button(lang.t("drawing-roughness-clear", "Clear")).clicked() {
                        outcome = GeneralToleranceEditorOutcome::Commit(None);
                    }
                    if ui.button(lang.t("drawing-cancel", "Cancel")).clicked() {
                        outcome = GeneralToleranceEditorOutcome::Cancel;
                    }
                });
            });
        outcome
    }
}

fn segment_distance_sq(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-18 {
        return (p[0] - a[0]).powi(2) + (p[1] - a[1]).powi(2);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
    let q = [a[0] + dx * t, a[1] + dy * t];
    (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)
}

/// Picks a tolerance note, general-tolerance TT item or zone boundary under a sheet-local point.
pub(crate) fn tolerance_item_at(
    page: &mcadr_model::drawing::DrawingPage,
    local: [f64; 2],
    zone_tolerance_mm: f64,
    page_index: usize,
) -> Option<super::ToleranceSelection> {
    let inside = |rect: &[f64; 4]| {
        local[0] >= rect[0] - 0.4 && local[0] <= rect[0] + rect[2] + 0.4 && local[1] >= rect[1] - 0.4 && local[1] <= rect[1] + rect[3] + 0.4
    };
    for (&index, rect) in &page.tolerance_note_rects {
        if inside(rect) {
            return Some(super::ToleranceSelection::Note { page: page_index, index });
        }
    }
    if page.general_tolerance_rect.as_ref().is_some_and(inside) {
        return Some(super::ToleranceSelection::General { page: page_index });
    }
    let limit = zone_tolerance_mm.max(0.05);
    for (index, boundary) in page.tolerance_zone_boundaries.iter().enumerate() {
        if boundary.points.windows(2).any(|pair| segment_distance_sq(local, pair[0], pair[1]) <= limit * limit) {
            return Some(super::ToleranceSelection::Zone { page: page_index, index });
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn draft_roundtrips_every_tolerance_variant() {
        let samples = [
            DimensionTolerance::Symmetric { value_mm: 0.1, dependent_mmc: true },
            DimensionTolerance::Limits { upper_mm: 0.19, lower_mm: -0.04, dependent_mmc: false },
            DimensionTolerance::Angular {
                symmetric: Some(AngularDeviation::new(5.0, AngularUnit::Minute)),
                upper: None,
                lower: None,
                dependent_mmc: false,
            },
            DimensionTolerance::Angular {
                symmetric: None,
                upper: Some(AngularDeviation::new(5.0, AngularUnit::Degree)),
                lower: Some(AngularDeviation::new(-2.0, AngularUnit::Degree)),
                dependent_mmc: false,
            },
            DimensionTolerance::Field {
                field: "H7".into(),
                show_numeric_in_parens: true,
                letter_nominal: false,
                upper_mm: None,
                lower_mm: None,
                ledge: true,
                dependent_mmc: false,
            },
            DimensionTolerance::Fit {
                hole: FitPart::field("H7"),
                shaft: FitPart::field("e8"),
                mode: FitDisplayMode::FractionFields,
                dependent_mmc: false,
            },
            DimensionTolerance::Fit {
                hole: FitPart::field("H11"),
                shaft: FitPart::limits(-0.1, -0.2),
                mode: FitDisplayMode::SinglePart { side: FitSide::Shaft, pos_label: Some("3".into()) },
                dependent_mmc: true,
            },
            DimensionTolerance::LimitBound { bound: LimitBound::Min, dependent_mmc: false },
        ];
        for sample in samples {
            let draft = DimensionToleranceDraft::new(Some(&sample), Some(50.0), matches!(sample, DimensionTolerance::Angular { .. }));
            assert_eq!(draft.build().unwrap(), Some(sample), "roundtrip failed");
        }
        let empty = DimensionToleranceDraft::new(None, Some(50.0), false);
        assert_eq!(empty.build().unwrap(), None);
    }

    #[test]
    fn draft_validation_rejects_bad_numbers_and_fit_parts() {
        let mut draft = DimensionToleranceDraft::new(None, Some(50.0), false);
        draft.mode = ToleranceMode::Symmetric;
        draft.symmetric_value = "-1".into();
        assert_eq!(draft.build(), Err("drawing-tolerance-invalid-number"));
        draft.mode = ToleranceMode::Limits;
        draft.upper_mm = "-0.1".into();
        draft.lower_mm = "0.2".into();
        assert_eq!(draft.build(), Err("drawing-tolerance-inverted-limits"));
        draft.mode = ToleranceMode::Field;
        draft.field = "  ".into();
        assert_eq!(draft.build(), Err("drawing-tolerance-field-empty"));
        draft.mode = ToleranceMode::Fit;
        draft.fit_hole_field = String::new();
        draft.fit_shaft_field = "h6".into();
        assert_eq!(draft.build(), Err("drawing-tolerance-fit-incomplete"));
    }
}
