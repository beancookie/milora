//! 界面语言：后端产生的提示、错误和阶段文案都走这里。
//!
//! 前端也有自己的词典（`web/common.js` 里的 `STR`）；两边通过 `POST /api/lang`
//! 同步，后端在生成快照时按当前语言挑选文案。

/// 支持的语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    /// 简体中文。
    #[default]
    Zh,
    /// English。
    En,
}

impl Lang {
    /// `zh-CN` / `en-US` 等 BCP 47 标签；非英文一律落到中文。
    pub fn from_code(code: &str) -> Self {
        if code.trim().to_ascii_lowercase().starts_with("en") {
            Self::En
        } else {
            Self::Zh
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh-CN",
            Self::En => "en-US",
        }
    }
}

/// 按当前语言选择一句文案。
pub fn tr(lang: Lang, zh: impl Into<String>, en: impl Into<String>) -> String {
    match lang {
        Lang::Zh => zh.into(),
        Lang::En => en.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_language_codes() {
        assert_eq!(Lang::from_code("en-US"), Lang::En);
        assert_eq!(Lang::from_code("EN"), Lang::En);
        assert_eq!(Lang::from_code("zh-CN"), Lang::Zh);
        assert_eq!(Lang::from_code(""), Lang::Zh);
    }

    #[test]
    fn picks_translation() {
        assert_eq!(tr(Lang::Zh, "中文", "English"), "中文");
        assert_eq!(tr(Lang::En, "中文", "English"), "English");
    }
}
