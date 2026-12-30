//! 3-language runtime localization engine (`简体中文` / `繁體中文` / `English`)
//! with safe `%@` / `%1$@`..`%9$@` formatting and English `(s)` pluralization.
//!
//! 1:1 port of `Localization.swift`'s formatting, pluralization, and phrase-table model.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum InterfaceLanguage {
    #[default]
    System,
    ZhHans,
    ZhHant,
    En,
}

impl InterfaceLanguage {
    pub const ALL: [Self; 4] = [Self::System, Self::ZhHans, Self::ZhHant, Self::En];

    pub fn resolve(self, system_locale: Option<&str>) -> ResolvedLanguage {
        match self {
            Self::ZhHans => ResolvedLanguage::ZhHans,
            Self::ZhHant => ResolvedLanguage::ZhHant,
            Self::En => ResolvedLanguage::En,
            Self::System => system_locale
                .and_then(ResolvedLanguage::from_identifier)
                .unwrap_or(ResolvedLanguage::ZhHans),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ResolvedLanguage {
    #[default]
    ZhHans,
    ZhHant,
    En,
}

impl ResolvedLanguage {
    pub fn from_identifier(id: &str) -> Option<Self> {
        let lower = id.replace('_', "-").to_ascii_lowercase();
        let parts: Vec<&str> = lower.split(['-', '.']).filter(|s| !s.is_empty()).collect();
        match parts.first().copied()? {
            "en" => Some(Self::En),
            "zh" => {
                let is_trad = !parts.contains(&"hans")
                    && parts
                        .iter()
                        .skip(1)
                        .any(|p| matches!(*p, "hant" | "tw" | "hk" | "mo"));
                Some(if is_trad { Self::ZhHant } else { Self::ZhHans })
            }
            _ => None,
        }
    }
}

pub struct MSnipL10n;

impl MSnipL10n {
    /// Translates a Simplified Chinese source key into the target language.
    pub fn tr(lang: ResolvedLanguage, key: &str) -> String {
        match lang {
            ResolvedLanguage::ZhHans => key.to_owned(),
            ResolvedLanguage::En => Self::en_table(key).unwrap_or(key).to_owned(),
            ResolvedLanguage::ZhHant => Self::to_zh_hant(key),
        }
    }

    /// Translates and safely formats `%@`, `%1$@`..`%9$@`, `%%`, and English `(s)` pluralization.
    pub fn tr_fmt(lang: ResolvedLanguage, key: &str, args: &[&str]) -> String {
        let tmpl = Self::tr(lang, key);
        Self::format(&tmpl, args)
    }

    pub fn format(template: &str, args: &[&str]) -> String {
        if !template.contains('%') {
            return template.to_owned();
        }
        let mut out = String::with_capacity(template.len() + 16);
        let bytes = template.as_bytes();
        let mut i = 0;
        let mut sequential = 0usize;
        let mut last_arg: Option<&str> = None;

        let push_text = |out: &mut String, seg: &str, last: Option<&str>| {
            if seg.contains("(s)") {
                out.push_str(&Self::resolve_plural(seg, last.or_else(|| args.first().copied())));
            } else {
                out.push_str(seg);
            }
        };

        let mut lit_start = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'%' {
                    push_text(&mut out, &template[lit_start..i], last_arg);
                    out.push('%');
                    i += 2;
                    lit_start = i;
                    continue;
                }
                if i + 1 < bytes.len() && bytes[i + 1] == b'@' {
                    push_text(&mut out, &template[lit_start..i], last_arg);
                    last_arg = args.get(sequential).copied();
                    if let Some(a) = last_arg {
                        out.push_str(a);
                    }
                    sequential += 1;
                    i += 2;
                    lit_start = i;
                    continue;
                }
                if i + 3 < bytes.len()
                    && (b'1'..=b'9').contains(&bytes[i + 1])
                    && bytes[i + 2] == b'$'
                    && bytes[i + 3] == b'@'
                {
                    push_text(&mut out, &template[lit_start..i], last_arg);
                    let pos = (bytes[i + 1] - b'1') as usize;
                    last_arg = args.get(pos).copied();
                    if let Some(a) = last_arg {
                        out.push_str(a);
                    }
                    i += 4;
                    lit_start = i;
                    continue;
                }
            }
            i += 1;
        }
        push_text(&mut out, &template[lit_start..], last_arg);
        out
    }

    pub fn resolve_plural(text: &str, count: Option<&str>) -> String {
        let Some(raw) = count else {
            return text.to_owned();
        };
        let cleaned = raw.trim().replace(',', "");
        let Ok(val) = cleaned.parse::<f64>() else {
            return text.to_owned();
        };
        let rep = if (val - 1.0).abs() < 1e-9 { "" } else { "s" };
        text.replace("(s)", rep)
    }

    fn en_table(key: &str) -> Option<&'static str> {
        Some(match key {
            "常规" => "General",
            "快捷键" => "Shortcuts",
            "AI 与翻译" => "AI & Translate",
            "识别与隐私" => "Recognition & Privacy",
            "即将推出" => "Coming Soon",
            "画布快捷键" => "Canvas Shortcuts",
            "打码并复制图片" => "Redact & Copy Image",
            "关于" => "About",
            "外观与质感" => "Appearance & Surface",
            "界面外观" => "Appearance",
            "表面材质" => "Material",
            "跟随系统" => "System",
            "明亮" => "Light",
            "暗黑" => "Dark",
            "界面语言" => "Language",
            "经典" => "Classic",
            "磨砂" => "Frosted",
            "液态玻璃" => "Liquid Glass",
            "截屏与导出" => "Capture & Export",
            "自动识别窗口与控件" => "Auto-Snap Windows & Controls",
            "终端粘贴自动附带路径" => "Smart Terminal Path Paste",
            "导出图片格式" => "Export Format",
            "按 1× 逻辑倍率导出" => "Export at 1× Scale",
            "贴图与暂存架" => "Pins & Top Shelf",
            "顶部暂存架" => "Top Shelf",
            "悬停展开" => "Top-Edge Hover",
            "快捷键切换" => "Hotkey Toggle",
            "常驻显示" => "Always Shown",
            "历史截图保留数" => "Capture History Limit",
            "提示停留秒数" => "Toast Hold (s)",
            "贴图外发光" => "Pin Luminous Glow",
            "快捷启动" => "Quick Actions",
            "区域截图" => "Area Capture",
            "剪贴板贴图" => "Pin Clipboard",
            "顶部暂存架开关" => "Toggle Top Shelf",
            "显隐全部贴图" => "Toggle All Pins",
            "重置为默认" => "Reset Defaults",
            "已复制到剪贴板" => "Copied to Clipboard",
            "已保存 %@" => "Saved %@",
            "共 %@ 项" => "%@ item(s)",
            "复制" => "Copy",
            "贴图" => "Pin",
            "保存" => "Save",
            "关闭" => "Close",
            "清空历史" => "Clear History",
            "代码便签" => "Code Note",
            "文本便签" => "Text Note",
            "全局热键" => "Global Hotkeys",
            "画布单键" => "Canvas Single-Key Shortcuts",
            "跨平台原生截图、圈记、贴图与效率工作台" => {
                "Cross-platform native screenshot, annotation, pin & productivity studio"
            }
            "轻量零内置大模型架构 · M4/M5 接入离线 OCR 与多引擎翻译" => {
                "Lightweight zero-bundled-model architecture · M4/M5 brings offline OCR & multi-engine translation"
            }
            "文字识别 (OCR)" => "Text Recognition (OCR)",
            "公式识别 (LaTeX)" => "Formula Recognition (LaTeX)",
            "识别引擎" => "Engine",
            "呈现方式" => "Presentation",
            "自动" => "Auto",
            "静默直拷" => "Silent Copy",
            "双栏面板" => "Dual Pane",
            "包裹格式" => "Wrap Format",
            "一键打码" => "Auto Redact",
            "打码样式" => "Redaction Style",
            "马赛克" => "Mosaic",
            "毛玻璃" => "Blur",
            "纯色遮挡" => "Solid",
            "智能补底" => "Auto Fill",
            "保持换行" => "Preserve Lines",
            "合并段落" => "Merge Paragraphs",
            "表格" => "Table",
            "文本" => "Text",
            "原图" => "Source",
            "改看双栏" => "Open Dual Pane",
            "正在识字…" => "Recognizing…",
            "复制全部" => "Copy All",
            "复制公式" => "Copy Formula",
            "复制 Markdown" => "Copy Markdown",
            "复制 TSV" => "Copy TSV",
            "应用打码" => "Apply Redaction",
            "扫描码" => "Barcodes",
            "识字" => "OCR",
            "公式" => "LaTeX",
            "长截图" => "Longshot",
            "复制链接" => "Copy Link",
            "复制密码" => "Copy Password",
            "复制密钥" => "Copy Secret",
            "打开" => "Open",
            "写邮件" => "Compose",
            "呼叫" => "Call",
            "暂无内容" => "No Content",
            "敏感字段" => "Sensitive",
            "Apple 离线" => "Apple Offline",
            "AI 视觉" => "Vision LLM",
            "百度 OCR" => "Baidu OCR",
            "腾讯 OCR" => "Tencent OCR",
            "有道 OCR" => "Youdao OCR",
            "自定义 OCR" => "Custom OCR",
            "视觉大模型" => "Vision LLM",
            "离线基础" => "Offline Basic",
            "自定义" => "Custom",
            "纯 LaTeX" => "Raw LaTeX",
            "$行内$" => "$Inline$",
            "$$行间$$" => "$$Block$$",
            "\\[块级\\]" => "\\[Display\\]",
            "识别出表格" => "Table",
            "大区域/长图" => "Large / Long",
            "静默行数上限" => "Silent Lines",
            "静默字数上限" => "Silent Chars",
            "不限" => "Off",
            "本地离线" => "On-device",
            "多模态大模型" => "Multimodal LLM",
            "云端 API" => "Cloud API",
            "自定义接口" => "Custom HTTP",
            "专用公式服务" => "Formula API",
            "学术公式服务" => "Math API",
            "无需联网" => "Offline",
            "本地模型" => "Local model",
            "本地 OCR 已就绪" => "Local OCR ready",
            "缺少本地语言包" => "Missing language pack",
            "检测中…" => "Checking…",
            "重新检测" => "Re-check",
            _ => return None,
        })
    }

    fn to_zh_hant(key: &str) -> String {
        const PHRASES: &[(&str, &str)] = &[
            ("快捷键", "快捷鍵"),
            ("常规", "一般"),
            ("语言", "語言"),
            ("截图", "截圖"),
            ("截屏", "截圖"),
            ("贴图", "貼圖"),
            ("暂存架", "暫存架"),
            ("自动", "自動"),
            ("识别", "辨識"),
            ("窗口", "視窗"),
            ("控件", "控制項"),
            ("终端", "終端機"),
            ("粘贴", "貼上"),
            ("附带", "附帶"),
            ("路径", "路徑"),
            ("导出", "匯出"),
            ("图片", "圖片"),
            ("逻辑", "邏輯"),
            ("悬停", "懸停"),
            ("展开", "展開"),
            ("切换", "切換"),
            ("常驻", "常駐"),
            ("显示", "顯示"),
            ("历史", "歷史"),
            ("保留数", "保留數"),
            ("提示", "提示"),
            ("秒数", "秒數"),
            ("外发光", "外發光"),
            ("启动", "啟動"),
            ("区域", "區域"),
            ("剪贴板", "剪貼簿"),
            ("开关", "開關"),
            ("显隐", "顯隱"),
            ("全部", "全部"),
            ("重置", "重設"),
            ("默认", "預設"),
            ("复制", "複製"),
            ("保存", "儲存"),
            ("关闭", "關閉"),
            ("清空", "清空"),
            ("代码", "程式碼"),
            ("便签", "便籤"),
            ("热键", "熱鍵"),
            ("画布", "畫布"),
            ("单键", "單鍵"),
            ("质感", "質感"),
            ("外观", "外觀"),
            ("跟随", "跟隨"),
            ("系统", "系統"),
            ("经典", "經典"),
            ("液态", "液態"),
            ("与", "與"),
            ("翻译", "翻譯"),
            ("关于", "關於"),
            ("项", "項"),
            ("轻量", "輕量"),
            ("架构", "架構"),
            ("离线", "離線"),
            ("云端", "雲端"),
            ("多引擎", "多引擎"),
            ("跨平台", "跨平台"),
            ("圈记", "圈記"),
            ("效率", "效率"),
            ("工作台", "工作台"),
            ("顶部", "頂部"),
            ("双栏", "雙欄"),
            ("静默", "靜默"),
            ("呈现", "呈現"),
            ("换行", "換行"),
            ("打码", "打碼"),
            ("马赛克", "馬賽克"),
            ("纯色", "純色"),
            ("遮挡", "遮擋"),
            ("链接", "連結"),
            ("密码", "密碼"),
            ("密钥", "金鑰"),
            ("长图", "長圖"),
            ("长截图", "長截圖"),
            ("识字", "辨識"),
            ("视觉", "視覺"),
            ("自定义", "自訂"),
            ("块级", "區塊"),
            ("字数", "字數"),
            ("行数", "行數"),
            ("区域", "區域"),
            ("邮件", "郵件"),
            ("打开", "開啟"),
            ("应用", "套用"),
            ("隐私", "隱私"),
            ("即将", "即將"),
        ];
        let mut out = key.to_owned();
        for &(from, to) in PHRASES {
            if out.contains(from) {
                out = out.replace(from, to);
            }
        }
        out
    }
}
