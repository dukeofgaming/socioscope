#[allow(dead_code)]
pub struct Theme {
    pub bg: &'static str,
    pub stage: &'static str,
    pub raised: &'static str,
    pub line: &'static str,
    pub text: &'static str,
    pub muted: &'static str,
    pub faint: &'static str,
    pub bone: &'static str,
    pub ink: &'static str,
    pub warn: &'static str,
    pub monitor: &'static str,
}

#[allow(dead_code)]
pub fn theme() -> Theme {
    Theme {
        bg: "#0E0F12",
        stage: "#13151A",
        raised: "#1C1F27",
        line: "#2A2D36",
        text: "#F3F0E8",
        muted: "#A4A7B0",
        faint: "#6E727C",
        bone: "#F3F0E8",
        ink: "#14161B",
        warn: "#E07A5F",
        monitor: "#000000",
    }
}

const SPEAKERS: [&str; 6] = [
    "#8FB4FF", "#E2A36A", "#7EC8B8", "#E08B9A", "#D4C07A", "#B0A6E4",
];

pub fn speaker_color(name: &str) -> &'static str {
    if name.is_empty() {
        return "#8B909C";
    }
    let mut hash = 2166136261u32;
    for byte in name.bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(16777619);
    }
    SPEAKERS[hash as usize % SPEAKERS.len()]
}
