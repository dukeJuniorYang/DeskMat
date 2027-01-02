//! 数值字段：滑轨 + 数字框的取值口径（纯函数，不碰窗口、不读时钟）。
//!
//! 设置面板里整数 / 浮点型配置画成「滑轨 + 数字框」一组控件：滑轨只有离散格位，
//! 数字框可以键入任意文本。两边怎么对齐、键入的文本怎么规范化、越界怎么办，
//! 全部在这一层定死，平台层只负责把值写回控件、把文本改回原样。
//!
//! 三条固定口径：
//!
//! 1. **滑轨永远只有一个合法值**：位置 `i` 对应 `min + i * step`，用户拖到哪就是哪个值，
//!    不存在「拖到一半的中间值」。
//! 2. **数字框允许写错**：解析失败或越界时不报错拒绝整个面板，而是回退到上一个有效值
//!    （由调用方用滑轨当前位置承载），错误文本由 [`NumberSpec::commit`] 返回给状态栏。
//! 3. **格式化是闭环的**：`commit(format(v))` 恒等于 `format(v)`，写回配置的永远是规范文本。

use crate::error::{Error, Result};

/// 滑轨分格数的上限（也是默认值）。
///
/// 100 格让浮点区间（如 0–1）落到 0.01 的分辨率，同时保证滑轨拖动不会一格一像素发涩。
pub const SLIDER_STEPS: u32 = 100;

/// 数值字段的取值规格。
///
/// 由 schema 的取值区间派生（[`NumberSpec::from_range`]），步长按「区间 ÷ 100 格」自动取整：
/// 整数区间至少 1，浮点区间取到分格精度。将来插件能把步长写进声明时，用
/// [`NumberSpec::with_step`] 覆盖即可，调用方不需要改。
#[derive(Debug, Clone, PartialEq)]
pub struct NumberSpec {
    /// 下界（含）。
    pub min: f64,
    /// 上界（含）。
    pub max: f64,
    /// 滑轨单格对应的值增量。
    pub step: f64,
    /// 是否只接受整数（键入 `1.5` 视为非法）。
    pub integer: bool,
    /// 单位后缀（如 `%`）；仅在提示文案里使用，不参与数值比较。
    pub unit: Option<String>,
}

impl NumberSpec {
    /// 按 schema 的取值区间派生规格；区间非法（非有限、上界不大于下界）时返回 `None`。
    ///
    /// 整数区间把步长向上取整到至少 1，避免出现「整数格位上出现小数」。
    pub fn from_range(min: f64, max: f64, integer: bool) -> Option<Self> {
        if !min.is_finite() || !max.is_finite() || max <= min {
            return None;
        }
        let span = max - min;
        let step = if integer {
            (span / f64::from(SLIDER_STEPS)).ceil().max(1.0)
        } else {
            span / f64::from(SLIDER_STEPS)
        };
        if !step.is_finite() || step <= 0.0 {
            return None;
        }
        Some(Self {
            min,
            max,
            step,
            integer,
            unit: None,
        })
    }

    /// 换成显式步长（例如插件声明了 `step`）。
    ///
    /// 步长非法（非有限、非正、超过整个区间）时保留原步长，不把字段变成不可用的控件。
    pub fn with_step(mut self, step: f64) -> Self {
        if step.is_finite() && step > 0.0 && step <= self.max - self.min {
            self.step = step;
        }
        self
    }

    /// 挂上单位后缀（仅供提示文案使用）。
    pub fn with_unit(mut self, unit: impl Into<String>) -> Self {
        let unit = unit.into();
        self.unit = if unit.trim().is_empty() {
            None
        } else {
            Some(unit)
        };
        self
    }

    /// 滑轨格数：`[min, max]` 按步长切出来的段数，至少 1、最多 [`SLIDER_STEPS`]。
    ///
    /// 显式步长比自动步长粗时格数会少于 [`SLIDER_STEPS`]；极端细的显式步长也不会让滑轨
    /// 超过 [`SLIDER_STEPS`] 格（超出部分靠数字框承载精度）。
    pub fn steps(&self) -> u32 {
        let count = ((self.max - self.min) / self.step).round();
        if !count.is_finite() || count < 1.0 {
            return 1;
        }
        if count >= f64::from(SLIDER_STEPS) {
            return SLIDER_STEPS;
        }
        count as u32
    }

    /// 值 → 滑轨位置（四舍五入到最近格位，并夹在 `0..=steps` 内）。
    pub fn index_of(&self, value: f64) -> u32 {
        let raw = if value.is_finite() {
            ((value - self.min) / self.step).round()
        } else {
            0.0
        };
        let steps = self.steps();
        if !raw.is_finite() || raw <= 0.0 {
            return 0;
        }
        if raw >= f64::from(steps) {
            return steps;
        }
        raw as u32
    }

    /// 滑轨位置 → 值（落格位后夹在区间内；整数字段再取整）。
    pub fn value_of(&self, index: u32) -> f64 {
        let index = index.min(self.steps());
        self.normalize(self.min + f64::from(index) * self.step)
    }

    /// 解析键入文本：允许前后空白、正负号与单位后缀；整数字段拒绝非整数。
    ///
    /// 只做语法与类型判断，**不做区间夹取**——越界由 [`NumberSpec::normalize`] 处理，
    /// 这样调用方能区分「用户写错了」与「用户写的值太大」。
    pub fn parse(&self, raw: &str) -> Result<f64> {
        let mut text = raw.trim();
        if let Some(unit) = self.unit.as_deref() {
            if let Some(stripped) = text.strip_suffix(unit) {
                text = stripped.trim_end();
            }
        }
        if text.is_empty() {
            return Err(Error::Config("请输入数字".to_string()));
        }
        let value: f64 = text
            .parse()
            .map_err(|_| Error::Config(format!("'{text}' 不是数字")))?;
        if !value.is_finite() {
            return Err(Error::Config(format!("'{text}' 不是有限的数值")));
        }
        if self.integer && value.fract() != 0.0 {
            return Err(Error::Config(format!("'{text}' 不是整数")));
        }
        Ok(value)
    }

    /// 规范化：夹到区间内、落到最近的步长格位；整数字段再取整。
    ///
    /// 非有限值（NaN / ±inf）按区间下界处理，调用方拿到的永远是可写回配置的数。
    pub fn normalize(&self, value: f64) -> f64 {
        if !value.is_finite() {
            return self.min;
        }
        let clamped = value.clamp(self.min, self.max);
        let snapped = self.min + ((clamped - self.min) / self.step).round() * self.step;
        let bounded = snapped.clamp(self.min, self.max);
        if self.integer {
            bounded.round()
        } else {
            bounded
        }
    }

    /// 规范文本：整数字段无小数点，浮点字段按步长精度输出并去掉尾随的 0。
    pub fn format(&self, value: f64) -> String {
        let value = self.normalize(value);
        if self.integer {
            return format!("{}", value.round() as i64);
        }
        let precision = decimals(self.step);
        let text = format!("{value:.precision$}");
        trim_trailing_zeros(&text)
    }

    /// 一次完成「解析 → 规范化 → 规范文本」，供数字框在回车 / 失焦时调用。
    ///
    /// 解析失败时返回错误文本（调用方写进状态栏），越界不算失败——夹到边界后照样返回。
    pub fn commit(&self, raw: &str) -> Result<String> {
        let value = self.parse(raw)?;
        Ok(self.format(value))
    }

    /// 提示文案用的三段数值文本：`(min, max, step)`，不带词，便于调用方套模板。
    pub fn range_parts(&self) -> (String, String, String) {
        (
            self.format(self.min),
            self.format(self.max),
            self.format(self.step),
        )
    }
}

/// 步长的小数位数（用于输出精度）：`0.01` → 2，`1` → 0。
///
/// 浮点步长本身带二进制误差（`1.0/100` 打印出来是 `0.010000000000000000208…`），
/// 所以先按 10 位定点整形再去尾随 0，拿到的才是人眼意义上的「两位小数」。
fn decimals(step: f64) -> usize {
    if !step.is_finite() || step <= 0.0 {
        return 3;
    }
    let text = trim_trailing_zeros(&format!("{step:.10}"));
    match text.split_once('.') {
        Some((_, fraction)) => fraction.len().min(6),
        None => 0,
    }
}

/// 去掉小数部分尾随的 0，并去掉因此变成空的小数点。
fn trim_trailing_zeros(text: &str) -> String {
    if !text.contains('.') {
        return text.to_string();
    }
    let trimmed = text.trim_end_matches('0');
    let trimmed = trimmed.strip_suffix('.').unwrap_or(trimmed);
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试辅助：按区间派生规格；派不出来时先让断言失败，再给一个不参与断言的兜底值。
    fn derive_spec(min: f64, max: f64, integer: bool) -> NumberSpec {
        let derived = NumberSpec::from_range(min, max, integer);
        assert!(derived.is_some(), "{min}..{max} 应能派生规格");
        derived.unwrap_or(NumberSpec {
            min,
            max,
            step: 1.0,
            integer,
            unit: None,
        })
    }

    #[test]
    fn from_range_rejects_degenerate_ranges() {
        assert!(NumberSpec::from_range(f64::NAN, 1.0, false).is_none());
        assert!(NumberSpec::from_range(0.0, f64::INFINITY, false).is_none());
        assert!(NumberSpec::from_range(1.0, 1.0, false).is_none());
        assert!(NumberSpec::from_range(2.0, 1.0, true).is_none());
    }

    #[test]
    fn float_range_maps_hundred_steps() {
        let spec = derive_spec(0.0, 1.0, false);
        assert_eq!(spec.steps(), SLIDER_STEPS);
        assert_eq!(spec.index_of(0.0), 0);
        assert_eq!(spec.index_of(1.0), 100);
        assert_eq!(spec.index_of(0.37), 37);
        assert_eq!(spec.format(spec.value_of(37)), "0.37");
        // 越界位置被夹到两端。
        assert_eq!(spec.index_of(5.0), 100);
        assert_eq!(spec.index_of(-5.0), 0);
    }

    #[test]
    fn integer_range_keeps_whole_steps() {
        let spec = derive_spec(0.0, 1000.0, true);
        assert_eq!(spec.step, 10.0);
        assert_eq!(spec.steps(), 100);
        assert_eq!(spec.format(spec.value_of(3)), "30");
        // 细区间也不会出现 0 步长。
        let fine = derive_spec(0.0, 1.0, true);
        assert_eq!(fine.step, 1.0);
        assert_eq!(fine.steps(), 1);
    }

    #[test]
    fn parse_accepts_whitespace_sign_and_unit() -> Result<()> {
        let spec = NumberSpec::from_range(0.0, 100.0, false)
            .map(|spec| spec.with_unit("%"))
            .ok_or_else(|| Error::Config("规格派生失败".into()))?;
        assert_eq!(spec.parse("  42 ")?, 42.0);
        assert_eq!(spec.parse("+7")?, 7.0);
        assert_eq!(spec.parse("-3")?, -3.0);
        assert_eq!(spec.parse("18%")?, 18.0);
        assert_eq!(spec.parse(" 55 % ")?, 55.0);
        Ok(())
    }

    #[test]
    fn parse_rejects_empty_garbage_and_non_finite() {
        let spec = derive_spec(0.0, 100.0, false);
        assert!(spec.parse("").is_err());
        assert!(spec.parse("   ").is_err());
        assert!(spec.parse("abc").is_err());
        assert!(spec.parse("nan").is_err());
        assert!(spec.parse("inf").is_err());
        assert!(spec.parse("1.2.3").is_err());
    }

    #[test]
    fn parse_integer_accepts_whole_decimal_and_rejects_fraction() -> Result<()> {
        let spec = derive_spec(0.0, 100.0, true);
        assert_eq!(spec.parse("5")?, 5.0);
        assert_eq!(spec.parse("5.0")?, 5.0);
        assert!(spec.parse("5.5").is_err());
        Ok(())
    }

    #[test]
    fn normalize_clamps_and_snaps_to_grid() {
        let spec = derive_spec(0.0, 1.0, false);
        assert_eq!(spec.normalize(1.7), 1.0);
        assert_eq!(spec.normalize(-0.4), 0.0);
        assert_eq!(spec.format(spec.normalize(0.3333)), "0.33");
        // NaN / inf 落到下界，绝不给调用方一个不可写的值。
        assert_eq!(spec.normalize(f64::NAN), 0.0);
        assert_eq!(spec.normalize(f64::NEG_INFINITY), 0.0);
    }

    #[test]
    fn integer_normalize_rounds_to_whole_numbers() {
        let spec = derive_spec(0.0, 10.0, true);
        assert_eq!(spec.format(spec.normalize(3.6)), "4");
        assert_eq!(spec.format(spec.normalize(3.2)), "3");
        assert_eq!(spec.format(spec.normalize(99.0)), "10");
    }

    #[test]
    fn commit_is_idempotent_for_its_own_output() -> Result<()> {
        let spec = derive_spec(0.0, 1.0, false);
        let first = spec.commit("0.567")?;
        assert_eq!(first, "0.57");
        assert_eq!(spec.commit(&first)?, first);
        // 越界输入不算失败，夹到边界。
        assert_eq!(spec.commit("9")?, "1");
        assert_eq!(spec.commit("-2")?, "0");
        Ok(())
    }

    #[test]
    fn with_step_is_ignored_when_degenerate() {
        let spec = derive_spec(0.0, 1.0, false);
        assert_eq!(spec.clone().with_step(0.0).step, spec.step);
        assert_eq!(spec.clone().with_step(f64::NAN).step, spec.step);
        assert_eq!(spec.clone().with_step(2.0).step, spec.step);
        assert_eq!(spec.clone().with_step(0.05).step, 0.05);
        // 粗步长让格数变少，但滑轨仍然可用。
        assert_eq!(spec.with_step(0.25).steps(), 4);
    }

    #[test]
    fn range_parts_are_formatted_like_values() {
        let spec = derive_spec(0.0, 1.0, false);
        assert_eq!(
            spec.range_parts(),
            ("0".to_string(), "1".to_string(), "0.01".to_string())
        );
        let whole = derive_spec(0.0, 1000.0, true);
        assert_eq!(
            whole.range_parts(),
            ("0".to_string(), "1000".to_string(), "10".to_string())
        );
    }
}
