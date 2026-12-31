//! Figleaf remeasures the same labels as the picture changes. Keep the most
//! recent single-run results for this window's fixed CoreText font set.
use figleaf::{
    Error,
    text::{coretext::CoreText, *},
};
use std::collections::{HashMap, VecDeque};

#[derive(Default)]
struct Label {
    breaks: Option<TextBoundaries>,
    variants: VecDeque<Variant>,
}
struct Variant {
    run: TextRun,
    fonts: Option<Vec<TextRun>>,
    metrics: Option<Metrics>,
}
impl Label {
    fn variant(&mut self, run: &TextRun) -> &mut Variant {
        if let Some(i) = self.variants.iter().position(|v| &v.run == run) {
            return &mut self.variants[i];
        }
        if self.variants.len() == 6 {
            self.variants.pop_front();
        }
        self.variants.push_back(Variant {
            run: run.clone(),
            fonts: None,
            metrics: None,
        });
        self.variants.back_mut().unwrap()
    }
}

pub struct Fonts {
    core: CoreText,
    labels: HashMap<String, Label>,
    order: VecDeque<String>,
}
impl Fonts {
    pub fn new(core: CoreText) -> Self {
        Self {
            core,
            labels: HashMap::new(),
            order: VecDeque::new(),
        }
    }
    fn label(&mut self, text: &str) -> (&mut CoreText, &mut Label) {
        if !self.labels.contains_key(text) {
            if self.order.len() == 1024 {
                self.labels.remove(&self.order.pop_front().unwrap());
            }
            self.order.push_back(text.into());
            self.labels.insert(text.into(), Label::default());
        }
        (&mut self.core, self.labels.get_mut(text).unwrap())
    }
}
impl Backend for Fonts {
    fn resolve_fonts(&mut self, runs: &[TextRun]) -> Result<Vec<TextRun>, Error> {
        let [run] = runs else {
            return self.core.resolve_fonts(runs);
        };
        let (core, label) = self.label(&run.text);
        let slot = &mut label.variant(run).fonts;
        if let Some(found) = slot {
            return Ok(found.clone());
        }
        let resolved = core.resolve_fonts(runs)?;
        *slot = Some(resolved.clone());
        Ok(resolved)
    }
    fn measure_runs(&mut self, runs: &[TextRun]) -> Result<Metrics, Error> {
        let [run] = runs else {
            return self.core.measure_runs(runs);
        };
        let (core, label) = self.label(&run.text);
        let slot = &mut label.variant(run).metrics;
        if let Some(found) = *slot {
            return Ok(found);
        }
        let metrics = core.measure_runs(runs)?;
        *slot = Some(metrics);
        Ok(metrics)
    }
    fn text_boundaries(&mut self, text: &str) -> Result<TextBoundaries, Error> {
        let (core, label) = self.label(text);
        if let Some(found) = &label.breaks {
            return Ok(found.clone());
        }
        let breaks = core.text_boundaries(text)?;
        label.breaks = Some(breaks.clone());
        Ok(breaks)
    }
    fn validate_decoration(&mut self, opts: DecorationOptions) -> Result<(), Error> {
        self.core.validate_decoration(opts)
    }
    fn validate_open_type_features(
        &mut self,
        style: Style,
        features: &[OpenTypeFeature],
    ) -> Result<(), Error> {
        self.core.validate_open_type_features(style, features)
    }
    fn outline_runs(&mut self, runs: &[TextRun]) -> Result<RunOutlines, Error> {
        self.core.outline_runs(runs)
    }
    fn natural_line_height(&mut self, style: Style) -> Result<f32, Error> {
        self.core.natural_line_height(style)
    }
    fn raster_runs(&mut self, runs: &[TextRun], width: f32, scale: f32) -> Result<RunMask, Error> {
        self.core.raster_runs(runs, width, scale)
    }
    fn raster(&mut self, text: &str, style: Style, width: f32, scale: f32) -> Result<Mask, Error> {
        self.core.raster(text, style, width, scale)
    }
    fn measure(&mut self, text: &str, style: Style) -> Result<Metrics, Error> {
        self.core.measure(text, style)
    }
}

#[test]
fn measurements_follow_the_entire_style() {
    let mut cached = Fonts::new(super::fonts());
    let mut reference = super::fonts();
    let label = "Crème brûlée";
    for size in [12., 17., 12.] {
        let runs = [TextRun::new(label).font(1).size(size, size + 4.)];
        assert_eq!(
            cached.resolve_fonts(&runs).unwrap(),
            reference.resolve_fonts(&runs).unwrap()
        );
        assert_eq!(
            cached.measure_runs(&runs).unwrap().advance,
            reference.measure_runs(&runs).unwrap().advance
        );
    }
    assert_eq!(cached.labels[label].variants.len(), 2);
}
