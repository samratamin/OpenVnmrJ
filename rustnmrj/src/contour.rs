use crate::two_d::{FrequencyAxis, Spectrum};
use eframe::egui::{self, Color32, Stroke, Ui};
use egui_plot::{Plot, PlotPoint};

const SAMPLES: usize = 320;
const LEVELS: usize = 9;
const FIRST_LEVEL: f32 = 0.022;

pub(crate) struct Contours {
    f2: FrequencyAxis,
    f1: FrequencyAxis,
    segments: Vec<Segment>,
    axis_names: [&'static str; 2],
}

struct Segment {
    ends: [PlotPoint; 2],
    level: usize,
    negative: bool,
}

impl Contours {
    pub fn from_spectrum(spectrum: &Spectrum) -> Self {
        let nx = spectrum.f2.count.min(SAMPLES);
        let ny = spectrum.f1.count.min(SAMPLES);
        let mut grid = vec![0.0_f32; nx * ny];
        let mut maximum = 0.0_f32;
        for x in 0..spectrum.f2.count {
            let ix = x * (nx - 1) / (spectrum.f2.count - 1);
            for y in 0..spectrum.f1.count {
                let iy = y * (ny - 1) / (spectrum.f1.count - 1);
                let point = spectrum.absorbed(x, y);
                let bucket = &mut grid[ix * ny + iy];
                if point.abs() > bucket.abs() {
                    *bucket = point;
                    maximum = maximum.max(point.abs());
                }
            }
        }
        let mut result = Self {
            f2: spectrum.f2.clone(),
            f1: spectrum.f1.clone(),
            segments: Vec::new(),
            axis_names: spectrum.axis_names(),
        };
        if maximum == 0.0 || !maximum.is_finite() {
            return result;
        }
        let x_index = |x: f64| x * (result.f2.count - 1) as f64 / (nx - 1) as f64;
        let y_index = |y: f64| y * (result.f1.count - 1) as f64 / (ny - 1) as f64;
        for x in 0..nx - 1 {
            for y in 0..ny - 1 {
                let corners = [
                    grid[x * ny + y],
                    grid[(x + 1) * ny + y],
                    grid[(x + 1) * ny + y + 1],
                    grid[x * ny + y + 1],
                ];
                let min = corners.iter().copied().fold(f32::INFINITY, f32::min);
                let max = corners.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                for level in 0..LEVELS {
                    let height = maximum * FIRST_LEVEL * 1.45_f32.powi(level as i32);
                    if height > max.abs().max(min.abs()) {
                        break;
                    }
                    for (negative, threshold) in [(false, height), (true, -height)] {
                        if !(min < threshold && threshold <= max) {
                            continue;
                        }
                        let tile = [[x, y], [x + 1, y], [x + 1, y + 1], [x, y + 1]];
                        let mut crossings = [PlotPoint::new(0.0, 0.0); 4];
                        let mut count = 0;
                        for i in 0..4 {
                            let j = (i + 1) % 4;
                            if (corners[i] < threshold) == (corners[j] < threshold) {
                                continue;
                            }
                            let portion =
                                f64::from((threshold - corners[i]) / (corners[j] - corners[i]));
                            let interp = |index: usize| {
                                tile[i][index] as f64 * (1.0 - portion)
                                    + tile[j][index] as f64 * portion
                            };
                            crossings[count] =
                                PlotPoint::new(x_index(interp(0)), y_index(interp(1)));
                            count += 1;
                        }
                        if count == 4
                            && (corners.iter().sum::<f32>() / 4.0 < threshold)
                                != (corners[0] < threshold)
                        {
                            crossings.rotate_left(1);
                        }
                        for pair in crossings[..count].as_chunks::<2>().0 {
                            result.segments.push(Segment {
                                ends: [pair[0], pair[1]],
                                level,
                                negative,
                            });
                        }
                    }
                }
            }
        }
        result
    }

    pub(crate) fn display_axes(&mut self, spectrum: &Spectrum) {
        self.f2 = spectrum.f2.clone();
        self.f1 = spectrum.f1.clone();
    }

    pub fn draw(&self, ui: &mut Ui, id: usize, minimum: usize, negative: bool) {
        let x = self.f2.at((self.f2.count - 1) as f64)..=self.f2.at(0.0);
        let y = self.f1.at((self.f1.count - 1) as f64)..=self.f1.at(0.0);
        let plot = Plot::new(("vnmr-contours", id))
            .width(ui.available_width())
            .height(ui.available_height().max(100.0))
            .show_grid(false)
            .show_background(false)
            .show_x(false)
            .show_y(false)
            .invert_x(true)
            .x_axis_label(format!("{} ({})", self.axis_names[0], self.f2.unit()))
            .y_axis_label(format!("{} ({})", self.axis_names[1], self.f1.unit()))
            .include_x(*x.start())
            .include_x(*x.end())
            .include_y(*y.start())
            .include_y(*y.end());
        let response = plot.show(ui, |_| {});
        let transform = &response.transform;
        let clip = *transform.frame();
        let painter = ui.painter().with_clip_rect(clip);
        for segment in &self.segments {
            if segment.level < minimum || (!negative && segment.negative) {
                continue;
            }
            let points = segment.ends.map(|point| {
                let displayed = PlotPoint::new(self.f2.at(point.x), self.f1.at(point.y));
                transform.position_from_point(&displayed)
            });
            let color = if segment.negative {
                Color32::from_rgb(166, 63, 42)
            } else {
                Color32::from_rgb(32, 78, 130)
            };
            if egui::Rect::from_two_pos(points[0], points[1]).intersects(clip) {
                painter.line_segment(points, Stroke::new(0.9_f32, color));
            }
        }
    }
}
