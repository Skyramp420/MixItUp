// Nastavenia uložené priamo v headsete: sidetone, mikrofón, LED, auto-vypnutie, limit, ekvalizér.
// Tu je len protokol (bajty <-> hodnoty), bez USB – preto sa dá celý otestovať bez slúchadiel.
//
// Príkaz = [opkód, hodnota…], po ňom "ulož" (0x09, Nova 5 ešte 0x35 0x01).
// Nova 5 / 5X vráti na 0x20 celý blok nastavení: 10× EQ pásmo po 6 bajtoch, mikrofón, sidetone, limit.
// Zdroje protokolu: dokumentácia správania v HeadsetControl a linuxový ovládač hid-steelseries.
use serde::{Deserialize, Serialize};

pub const REQ_SETTINGS: [u8; 1] = [0x20];
pub const EQ_BANDS: usize = 10;
pub const EQ_FREQS: [u16; EQ_BANDS] = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
const Q_DEFAULT: u16 = 1414;
/// pásmo vypnuté v parametrickom EQ
const FREQ_OFF: u16 = 20001;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Model {
    Nova5,
    /// `readable`: vie vrátiť mikrofón/sidetone/limit (overené len na Gen 2)
    Nova7 { readable: bool },
}

/// Zapisujeme len do modelov, ktorých príkazy poznáme.
pub fn model(pid: u16) -> Option<Model> {
    match pid {
        0x2232 | 0x2253 => Some(Model::Nova5),
        0x227e => Some(Model::Nova7 { readable: true }),
        0x2202 | 0x22a1 | 0x2206 | 0x2258 | 0x229e | 0x22ad | 0x223a | 0x22a9 | 0x227a | 0x22a4 | 0x22a5 => {
            Some(Model::Nova7 { readable: false })
        }
        _ => None,
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Caps {
    pub sidetone_max: u8,
    pub mic_max: u8,
    pub eq_step: f32,
}

impl Model {
    pub fn caps(self) -> Caps {
        match self {
            Model::Nova5 => Caps { sidetone_max: 10, mic_max: 15, eq_step: 0.5 },
            Model::Nova7 { .. } => Caps { sidetone_max: 3, mic_max: 7, eq_step: 1.0 },
        }
    }
    pub fn readable(self) -> bool { !matches!(self, Model::Nova7 { readable: false }) }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Band {
    pub freq: u16,
    /// typ filtra v headsete (1 peak, 2 low-pass, 3 high-pass, 4 low-shelf, 5 high-shelf)
    pub kind: u8,
    /// dB, -10 až +10
    pub gain: f32,
    /// Q × 1000
    pub q: u16,
}

/// None = nevieme (headset to nevie povedať a appka to ešte nenastavila)
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub sidetone: Option<u8>,
    pub mic: Option<u8>,
    pub limiter: Option<bool>,
    pub led: Option<u8>,
    pub idle: Option<u8>,
    pub eq: Option<Vec<Band>>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "key", content = "value", rename_all = "lowercase")]
pub enum Change {
    Sidetone(u8),
    Mic(u8),
    Limiter(bool),
    /// jas LED pri stlmenom mikrofóne, 0–3
    Led(u8),
    /// minúty do vypnutia, 0 = nikdy
    Idle(u8),
    Eq(Vec<Band>),
}

impl Settings {
    pub fn apply(&mut self, c: &Change) {
        match c.clone() {
            Change::Sidetone(v) => self.sidetone = Some(v),
            Change::Mic(v) => self.mic = Some(v),
            Change::Limiter(v) => self.limiter = Some(v),
            Change::Led(v) => self.led = Some(v),
            Change::Idle(v) => self.idle = Some(v),
            Change::Eq(v) => self.eq = Some(v),
        }
    }
    /// čo headset naozaj povedal, má prednosť pred tým, čo si pamätáme
    pub fn overlay(&mut self, read: &Settings) {
        if read.sidetone.is_some() { self.sidetone = read.sidetone; }
        if read.mic.is_some() { self.mic = read.mic; }
        if read.limiter.is_some() { self.limiter = read.limiter; }
        if read.eq.is_some() { self.eq = read.eq.clone(); }
    }
    /// zmeny, ktorými sa dá tento stav poslať späť do headsetu
    pub fn changes(&self) -> Vec<Change> {
        let mut v = Vec::new();
        if let Some(x) = self.sidetone { v.push(Change::Sidetone(x)); }
        if let Some(x) = self.mic { v.push(Change::Mic(x)); }
        if let Some(x) = self.limiter { v.push(Change::Limiter(x)); }
        if let Some(x) = &self.eq { v.push(Change::Eq(x.clone())); }
        v
    }
    /// Potvrdil headset zmenu? None = táto hodnota sa prečítať nedá.
    pub fn confirms(&self, c: &Change) -> Option<bool> {
        match c {
            Change::Sidetone(v) => self.sidetone.map(|x| x == *v),
            Change::Mic(v) => self.mic.map(|x| x == *v),
            Change::Limiter(v) => self.limiter.map(|x| x == *v),
            Change::Eq(v) => self.eq.as_ref().map(|e| {
                e.len() == v.len() && e.iter().zip(v).all(|(a, b)| a.freq == b.freq && raw5(a.gain) == raw5(b.gain))
            }),
            Change::Led(_) | Change::Idle(_) => None,
        }
    }
}

fn raw5(gain: f32) -> u8 { ((gain + 10.0) * 2.0).round() as u8 }

fn check(v: u8, max: u8, what: &str) -> Result<u8, String> {
    if v <= max { Ok(v) } else { Err(format!("{what}: hodnota {v} je mimo rozsahu 0–{max}")) }
}

/// Štandardné krajné pásma sú shelf, len keď niečo robia; pásma upravené v GG necháme, ako sú.
fn kind_for(i: usize, b: &Band) -> u8 {
    let edge = match i { 0 => 4, 9 => 5, _ => 1 };
    let standard = b.freq == EQ_FREQS[i] && b.q == Q_DEFAULT && (b.kind == 1 || b.kind == edge);
    if !standard { b.kind } else if raw5(b.gain) == 20 { 1 } else { edge }
}

/// Pakety (bez report ID) v poradí, v akom idú do headsetu.
pub fn packets(m: Model, c: &Change) -> Result<Vec<Vec<u8>>, String> {
    let caps = m.caps();
    let nova5 = m == Model::Nova5;
    let main = match c {
        Change::Sidetone(v) => vec![0x39, check(*v, caps.sidetone_max, "Sidetone")?],
        Change::Mic(v) => vec![0x37, check(*v, caps.mic_max, "Mikrofón")?],
        Change::Limiter(on) => vec![if nova5 { 0x27 } else { 0x3a }, *on as u8],
        Change::Led(v) => {
            let v = check(*v, 3, "LED")? as usize;
            vec![0xae, if nova5 { [0x00, 0x01, 0x04, 0x0a][v] } else { v as u8 }]
        }
        // auto-vypnutie si headset uloží sám
        Change::Idle(min) => return Ok(vec![vec![0xa3, check(*min, 90, "Automatické vypnutie")?]]),
        Change::Eq(bands) => {
            if bands.len() != EQ_BANDS { return Err("Ekvalizér musí mať 10 pásiem".into()); }
            let mut p = vec![0x33];
            for (i, b) in bands.iter().enumerate() {
                if !(-10.0..=10.0).contains(&b.gain) { return Err("Ekvalizér: rozsah je -10 až +10 dB".into()); }
                if nova5 {
                    if !(20..=FREQ_OFF).contains(&b.freq) || !(200..=10000).contains(&b.q) || !(1..=5).contains(&b.kind) {
                        return Err(format!("Ekvalizér: neplatné pásmo {}", i + 1));
                    }
                    p.extend(b.freq.to_le_bytes());
                    p.push(kind_for(i, b));
                    p.push(raw5(b.gain));
                    p.extend(b.q.to_le_bytes());
                } else {
                    p.push((20.0 + b.gain.round()) as u8);
                }
            }
            p
        }
    };
    let mut out = vec![main, vec![0x09]];
    if nova5 { out.push(vec![0x35, 0x01]); }
    Ok(out)
}

/// Odpoveď na REQ_SETTINGS. None = iný alebo nezmyselný report.
pub fn parse_settings(m: Model, raw: &[u8]) -> Option<Settings> {
    // report ID 0 na začiatku môže a nemusí byť
    let d = if raw.len() > 1 && raw[0] == 0 { &raw[1..] } else { raw };
    if d.first() != Some(&0x20) { return None; }
    let caps = m.caps();
    let (mic, side, lim) = match m {
        Model::Nova5 if d.len() >= 64 => (d[61], d[62], d[63]),
        Model::Nova7 { readable: true } if d.len() >= 4 => (d[1], d[2], d[3]),
        _ => return None,
    };
    if mic > caps.mic_max || side > caps.sidetone_max || lim > 1 { return None; }
    Some(Settings {
        sidetone: Some(side),
        mic: Some(mic),
        limiter: Some(lim == 1),
        eq: if m == Model::Nova5 { parse_eq(&d[1..61]) } else { None },
        ..Default::default()
    })
}

fn parse_eq(d: &[u8]) -> Option<Vec<Band>> {
    let bands: Vec<Band> = d
        .chunks_exact(6)
        .map(|c| Band {
            freq: u16::from_le_bytes([c[0], c[1]]),
            kind: c[2],
            gain: c[3] as f32 / 2.0 - 10.0,
            q: u16::from_le_bytes([c[4], c[5]]),
        })
        .collect();
    let sane = |b: &Band| (20..=FREQ_OFF).contains(&b.freq) && (1..=5).contains(&b.kind) && b.gain <= 10.0 && (200..=10000).contains(&b.q);
    (bands.len() == EQ_BANDS && bands.iter().all(sane)).then_some(bands)
}

#[cfg(test)]
mod tests {
    use super::*;
    const N7: Model = Model::Nova7 { readable: false };

    fn eq(gains: [f32; 10]) -> Vec<Band> {
        gains.iter().zip(EQ_FREQS).map(|(&gain, freq)| Band { freq, kind: 1, gain, q: Q_DEFAULT }).collect()
    }
    /// blok nastavení, ako ho posiela Nova 5: EQ z paketu + mikrofón, sidetone, limit
    fn frame(bands: &[Band], mic: u8, side: u8, lim: u8) -> Vec<u8> {
        let mut f = packets(Model::Nova5, &Change::Eq(bands.to_vec())).unwrap()[0].clone();
        f[0] = 0x20;
        f.extend([mic, side, lim]);
        f
    }

    #[test]
    fn known_models_only() {
        assert_eq!(model(0x2253), Some(Model::Nova5));
        assert_eq!(model(0x2202), Some(N7));
        assert_eq!(model(0x220a), None); // 7P má iný hardvér
        assert_eq!(model(0x1234), None);
    }

    #[test]
    fn nova5_commands() {
        let p = |c| packets(Model::Nova5, &c).unwrap();
        let save = [vec![0x09], vec![0x35, 0x01]];
        assert_eq!(p(Change::Sidetone(10)), [vec![vec![0x39, 0x0a]], save.to_vec()].concat());
        assert_eq!(p(Change::Mic(15))[0], [0x37, 0x0f]);
        assert_eq!(p(Change::Limiter(true))[0], [0x27, 1]);
        assert_eq!((0..4).map(|v| p(Change::Led(v))[0][1]).collect::<Vec<_>>(), [0, 1, 4, 10]);
        assert_eq!(p(Change::Idle(30)), [[0xa3, 30]]);
    }

    #[test]
    fn nova7_commands() {
        let p = |c| packets(N7, &c).unwrap();
        assert_eq!(p(Change::Sidetone(3)), [vec![0x39, 3], vec![0x09]]);
        assert_eq!(p(Change::Limiter(true))[0], [0x3a, 1]);
        assert_eq!(p(Change::Led(2))[0], [0xae, 2]);
        let e = p(Change::Eq(eq([-10., 0., 10., 0., 0., 0., 0., 0., 0., 1.])));
        assert_eq!(e[0], [0x33, 10, 20, 30, 20, 20, 20, 20, 20, 20, 21]);
    }

    #[test]
    fn out_of_range_never_reaches_headset() {
        assert!(packets(Model::Nova5, &Change::Sidetone(11)).is_err());
        assert!(packets(N7, &Change::Sidetone(4)).is_err());
        assert!(packets(N7, &Change::Mic(8)).is_err());
        assert!(packets(Model::Nova5, &Change::Led(4)).is_err());
        assert!(packets(Model::Nova5, &Change::Idle(91)).is_err());
        assert!(packets(Model::Nova5, &Change::Eq(eq([10.5; 10]))).is_err());
        assert!(packets(Model::Nova5, &Change::Eq(eq([f32::NAN; 10]))).is_err());
        assert!(packets(Model::Nova5, &Change::Eq(vec![])).is_err());
    }

    #[test]
    fn nova5_eq_bytes() {
        let e = &packets(Model::Nova5, &Change::Eq(eq([3.5, 0., 0., 0., 0., 0., 0., 0., 0., -1.]))).unwrap()[0];
        assert_eq!(e.len(), 61); // + report ID sa zmestí do 64 bajtov
        assert_eq!(e[1..7], [32, 0, 4, 27, 0x86, 0x05]); // 32 Hz, low-shelf, +3,5 dB, Q 1,414
        assert_eq!(e[7..13], [64, 0, 1, 20, 0x86, 0x05]);
        assert_eq!(e[55..61], [0x80, 0x3e, 5, 18, 0x86, 0x05]); // 16 kHz, high-shelf, -1 dB
    }

    #[test]
    fn custom_gg_band_keeps_its_filter() {
        let mut b = eq([0.; 10]);
        b[0] = Band { freq: 90, kind: 3, gain: 2.0, q: 700 };
        let e = &packets(Model::Nova5, &Change::Eq(b)).unwrap()[0];
        assert_eq!(e[1..7], [90, 0, 3, 24, 0xbc, 0x02]);
    }

    #[test]
    fn nova5_reads_back_what_was_written() {
        let bands = eq([3.5, 5.5, 4., 1., -1.5, -1.5, -1., -1., -1., -1.]);
        let mut f = frame(&bands, 12, 4, 1);
        assert_eq!(f.len(), 64);
        let s = parse_settings(Model::Nova5, &f).unwrap();
        assert_eq!((s.sidetone, s.mic, s.limiter), (Some(4), Some(12), Some(true)));
        assert_eq!(s.confirms(&Change::Eq(bands)), Some(true));
        assert_eq!(s.confirms(&Change::Sidetone(5)), Some(false));
        assert_eq!(s.confirms(&Change::Led(1)), None);
        f.insert(0, 0); // s report ID
        assert_eq!(parse_settings(Model::Nova5, &f), Some(s));
    }

    #[test]
    fn rejects_other_reports() {
        assert_eq!(parse_settings(Model::Nova5, &[0xb0; 64]), None);
        assert_eq!(parse_settings(Model::Nova5, &[0x20, 1, 2]), None);
        let mut f = frame(&eq([0.; 10]), 12, 4, 1);
        f[62] = 200;
        assert_eq!(parse_settings(Model::Nova5, &f), None);
        // prázdne EQ = nevieme, ostatné platí
        let mut z = vec![0u8; 64];
        z[0] = 0x20;
        let s = parse_settings(Model::Nova5, &z).unwrap();
        assert_eq!((s.eq, s.sidetone), (None, Some(0)));
    }

    #[test]
    fn nova7_gen2_short_reply() {
        let s = parse_settings(model(0x227e).unwrap(), &[0x20, 7, 2, 1]).unwrap();
        assert_eq!((s.mic, s.sidetone, s.limiter), (Some(7), Some(2), Some(true)));
        assert_eq!(parse_settings(N7, &[0x20, 7, 2, 1]), None);
    }

    #[test]
    fn change_from_ui_json() {
        let c: Change = serde_json::from_str(r#"{"key":"sidetone","value":5}"#).unwrap();
        assert_eq!(c, Change::Sidetone(5));
        let c: Change = serde_json::from_str(r#"{"key":"eq","value":[{"freq":32,"kind":1,"gain":-2.5,"q":1414}]}"#).unwrap();
        assert!(matches!(c, Change::Eq(b) if b[0].gain == -2.5));
    }

    #[test]
    fn read_values_win_over_remembered() {
        let mut s = Settings { sidetone: Some(1), led: Some(3), ..Default::default() };
        s.overlay(&Settings { sidetone: Some(7), mic: Some(2), ..Default::default() });
        assert_eq!((s.sidetone, s.mic, s.led), (Some(7), Some(2), Some(3)));
    }
}
