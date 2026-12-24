//! Speech to words with times, on this computer: GigaAM v3 (SberDevices, MIT) for Russian and
//! Parakeet TDT v3 (NVIDIA, CC-BY-4.0) for other European languages, ONNX exports by istupakov.

use crate::{Progress, err, fetch_file, session};
use ort::session::{Session, SessionInputValue};
use ort::value::{Tensor, TensorElementType};
use snapling_core::i18n::{t, tf};
use snapling_core::look::Word;
use std::f32::consts::PI;
use std::ops::Range;
use std::path::Path;

const RATE: usize = 16_000;
const FFT: usize = 320;
const HOP: usize = 160;
const BINS: usize = FFT / 2 + 1;
const MELS: usize = 64;
const GIGAAM_VOCAB: &str = include_str!("../../../assets/speech/gigaam-v3-vocab.txt");

/// 20 ms, the step of the search for silence.
const STEP: usize = RATE / 50;
/// Loudest 100 ms of a chunk below this RMS: nobody speaks.
const SILENCE: f32 = 0.002;
/// Tokens the transducer may give without moving on.
const PER_FRAME: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechModel {
    Russian,
    /// 25 European languages.
    Many,
}

/// Name on disk and SHA-256.
type File = (&'static str, &'static str);

const RUSSIAN: &[File] = &[(
    "v3_e2e_ctc.int8.onnx",
    "2e3fcb7a7b66030336fd10c2fcfb033bd1dc7e1bf238fe5cfd83b1d0cfc9d28e",
)];

const MANY: &[File] = &[
    (
        "encoder-model.int8.onnx",
        "9aae7296cc0207f48dab8f983a8a359ec21cf7bdc224d0e70af1a817681cc441",
    ),
    (
        "decoder_joint-model.int8.onnx",
        "4a4a463225c6fb65618ce2d26b4a38e825a372a170b7dcbc1cd23a3e6d6dc5b0",
    ),
    (
        "nemo128.onnx",
        "52a876971ab68a567d3654ae5790234601146ca2808381204e00fdc5b99a3c07",
    ),
    (
        "vocab.txt",
        "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    ),
];

impl SpeechModel {
    pub const ALL: [SpeechModel; 2] = [SpeechModel::Russian, SpeechModel::Many];

    pub fn title(self) -> &'static str {
        match self {
            SpeechModel::Russian => t("Русская речь"),
            SpeechModel::Many => t("Другие языки Европы"),
        }
    }

    /// Size of the download.
    pub fn bytes(self) -> u64 {
        match self {
            SpeechModel::Russian => 224_893_347,
            SpeechModel::Many => 636_386_400 + 23_543_873 + 138_778 + 93_939,
        }
    }

    pub fn license(self) -> &'static str {
        match self {
            SpeechModel::Russian => "GigaAM v3, SberDevices, MIT",
            SpeechModel::Many => "Parakeet TDT 0.6b v3, NVIDIA, CC BY 4.0",
        }
    }

    fn folder(self) -> &'static str {
        match self {
            SpeechModel::Russian => "gigaam-v3",
            SpeechModel::Many => "parakeet-tdt-0.6b-v3",
        }
    }

    /// Commit of the repository on Hugging Face.
    fn commit(self) -> &'static str {
        match self {
            SpeechModel::Russian => "7f6d12bba540bd0b3bb1c198ad18d7e5b0f043c2",
            SpeechModel::Many => "14bad591109f9512ad41f964d38c55b3c5d4a67e",
        }
    }

    fn files(self) -> &'static [File] {
        match self {
            SpeechModel::Russian => RUSSIAN,
            SpeechModel::Many => MANY,
        }
    }

    pub fn installed(self, models: &Path) -> bool {
        let root = models.join(self.folder());
        self.files().iter().all(|(f, _)| root.join(f).is_file())
    }

    /// Called only after the user agreed.
    pub fn download(
        self,
        models: &Path,
        proxies: &[String],
        progress: &Progress,
    ) -> Result<(), String> {
        let root = models.join(self.folder());
        std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        progress.plan(self.files().len());
        for (file, sha) in self.files() {
            let repo = format!("istupakov/{}-onnx", self.folder());
            let url = format!(
                "https://huggingface.co/{repo}/resolve/{}/{file}",
                self.commit()
            );
            fetch_file(&url, &root.join(file), sha, proxies, progress)?;
        }
        Ok(())
    }
}

/// Log-mel features of GigaAM v3: periodic Hann window, power spectrum, HTK mel scale without
/// normalisation, frames only where the window fits, natural log of the value held in 1e-9..1e9.
struct Mel {
    window: Vec<f32>,
    twiddles: Vec<(f32, f32)>,
    /// For each band its first bin and weights.
    bands: Vec<(usize, Vec<f32>)>,
}

impl Mel {
    fn new() -> Self {
        let turn = |i: usize| 2.0 * PI * i as f32 / FFT as f32;
        let top = 2595.0 * (1.0 + 8000.0 / 700.0_f32).log10();
        let hz = |i: usize| {
            let mel = top * i as f32 / (MELS + 1) as f32;
            700.0 * (10f32.powf(mel / 2595.0) - 1.0)
        };
        let bin = |k: usize| k as f32 * RATE as f32 / FFT as f32;
        let bands = (0..MELS)
            .map(|m| {
                let (a, b, c) = (hz(m), hz(m + 1), hz(m + 2));
                let weight = |k: usize| ((bin(k) - a) / (b - a)).min((c - bin(k)) / (c - b));
                let first = (0..BINS).find(|&k| weight(k) > 0.0).unwrap_or(0);
                let weights = (first..BINS).map(weight).take_while(|w| *w > 0.0).collect();
                (first, weights)
            })
            .collect();
        Self {
            window: (0..FFT).map(|i| 0.5 - 0.5 * turn(i).cos()).collect(),
            twiddles: (0..FFT).map(|i| (turn(i).cos(), -turn(i).sin())).collect(),
            bands,
        }
    }

    /// Band after band, and the number of frames in each.
    fn features(&self, pcm: &[f32]) -> (Vec<f32>, usize) {
        let frames = (pcm.len() + HOP).saturating_sub(FFT) / HOP;
        let mut out = vec![0.0; MELS * frames];
        let mut input = vec![0.0; FFT];
        let mut bins = vec![(0.0, 0.0); FFT];
        for f in 0..frames {
            for (i, v) in input.iter_mut().enumerate() {
                *v = pcm[f * HOP + i] * self.window[i];
            }
            fft(&input, 1, &mut bins, &self.twiddles);
            for (m, (first, weights)) in self.bands.iter().enumerate() {
                let sum: f32 = weights
                    .iter()
                    .zip(&bins[*first..])
                    .map(|(w, (re, im))| w * (re * re + im * im))
                    .sum();
                out[m * frames + f] = sum.clamp(1e-9, 1e9).ln();
            }
        }
        (out, frames)
    }
}

/// Halves the length while it is even, then sums directly: 320 is five times a power of two.
fn fft(x: &[f32], stride: usize, out: &mut [(f32, f32)], tw: &[(f32, f32)]) {
    let n = out.len();
    if n % 2 == 1 {
        for (k, o) in out.iter_mut().enumerate() {
            *o = (0..n).fold((0.0, 0.0), |s, j| {
                let (c, d) = tw[j * k * stride % tw.len()];
                let v = x[j * stride];
                (s.0 + v * c, s.1 + v * d)
            });
        }
        return;
    }
    let (even, odd) = out.split_at_mut(n / 2);
    fft(x, stride * 2, even, tw);
    fft(&x[stride..], stride * 2, odd, tw);
    for (k, (e, o)) in even.iter_mut().zip(odd).enumerate() {
        let (c, d) = tw[k * stride];
        let w = (o.0 * c - o.1 * d, o.0 * d + o.1 * c);
        (*e, *o) = ((e.0 + w.0, e.1 + w.1), (e.0 - w.0, e.1 - w.1));
    }
}

/// Pieces of at most 28 s, cut where it is quietest from 20 s on.
fn chunks(pcm: &[f32]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while pcm.len() - from > 28 * RATE {
        let start = from + 20 * RATE;
        let power = powers(&pcm[start..from + 28 * RATE]);
        let quiet = power
            .windows(5)
            .map(|w| w.iter().sum::<f32>())
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |(i, _)| i);
        let cut = start + quiet * STEP + STEP * 5 / 2;
        out.push(from..cut);
        from = cut;
    }
    out.push(from..pcm.len());
    out
}

/// Energy of every 20 ms.
fn powers(pcm: &[f32]) -> Vec<f32> {
    pcm.chunks(STEP)
        .map(|c| c.iter().map(|v| v * v).sum())
        .collect()
}

fn silent(pcm: &[f32]) -> bool {
    let power = powers(pcm);
    let loudest = power
        .windows(5)
        .map(|w| w.iter().sum::<f32>())
        .fold(0.0, f32::max);
    loudest < SILENCE * SILENCE * (STEP * 5) as f32
}

/// A token and its frames, the end not included.
type Token = (usize, Range<usize>);

fn best(row: &[f32]) -> usize {
    row.iter()
        .enumerate()
        .fold((0, f32::MIN), |a, (i, &v)| if v > a.1 { (i, v) } else { a })
        .0
}

/// CTC: repeats collapse, blanks go.
fn collapse(logits: &[f32], classes: usize, blank: usize) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut last = blank;
    for (i, step) in logits.chunks_exact(classes).enumerate() {
        let id = best(step);
        if id != blank {
            match out.last_mut() {
                Some(tok) if id == last => tok.1.end = i + 1,
                _ => out.push((id, i..i + 1)),
            }
        }
        last = id;
    }
    out
}

/// Lines "token id"; ids go in order.
fn vocab(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.rsplit_once(' '))
        .map(|(token, _)| token.to_string())
        .collect()
}

/// Tokens glued to words: `▁` starts one. A lone sign such as a dash joins the word before.
/// `frame` is the length of a frame and `from` the time of the first, in seconds.
fn merge(tokens: &[Token], vocab: &[String], frame: f64, from: f64, out: &mut Vec<Word>) {
    let first = out.len();
    let mut fresh = true;
    for (id, at) in tokens {
        let Some(piece) = vocab.get(*id) else {
            continue;
        };
        if piece.starts_with('<') && piece.ends_with('>') {
            continue;
        }
        let text = piece.trim_start_matches('▁');
        fresh |= text.len() < piece.len();
        if text.is_empty() {
            continue;
        }
        let (start, end) = (from + at.start as f64 * frame, from + at.end as f64 * frame);
        let sign = !text.chars().any(char::is_alphanumeric);
        let joins = !fresh && first < out.len();
        match out.last_mut() {
            Some(w) if joins => {
                w.text.push_str(text);
                // A full stop may be heard long after its word.
                if !sign || !w.text.chars().any(char::is_alphanumeric) {
                    w.end = end;
                }
            }
            _ => out.push(Word {
                start,
                end,
                text: text.to_string(),
                at: None,
            }),
        }
        fresh = false;
    }
    let mut i = first;
    while i < out.len() {
        if out[i].text.chars().any(char::is_alphanumeric) {
            i += 1;
            continue;
        }
        let sign = out.remove(i);
        if i > first {
            let w = &mut out[i - 1].text;
            w.push(' ');
            w.push_str(&sign.text);
        }
    }
}

/// Recognised words end too early: up to 0.25 s more, but not over the next word.
fn settle(words: &mut [Word], total: f64) {
    for i in 0..words.len() {
        let next = words.get(i + 1).map_or(total, |w| w.start);
        let w = &mut words[i];
        w.end = (w.end + 0.25).min(next).max(w.start);
    }
}

enum Net {
    Ctc {
        net: Session,
        mel: Mel,
    },
    Tdt {
        features: Session,
        encoder: Session,
        decoder: Session,
    },
}

pub struct Speech {
    net: Net,
    vocab: Vec<String>,
}

type Inputs = Vec<(String, SessionInputValue<'static>)>;

/// The signal and its length under the names the model has for them.
fn signal(s: &Session, shape: Vec<usize>, data: Vec<f32>, len: usize) -> Result<Inputs, String> {
    let mut data = Some(data);
    s.inputs()
        .iter()
        .map(|i| {
            let value: SessionInputValue<'static> = if i.name().contains("len") {
                Tensor::from_array(([1usize], vec![len as i64]))
                    .map_err(err)?
                    .into()
            } else {
                let data = data.take().ok_or("unexpected model input")?;
                Tensor::from_array((shape.clone(), data))
                    .map_err(err)?
                    .into()
            };
            Ok((i.name().to_string(), value))
        })
        .collect()
}

/// Whole numbers in the type the input wants.
fn whole(s: &Session, name: &str, shape: &[usize], v: i64) -> Result<Inputs, String> {
    let wide = s
        .inputs()
        .iter()
        .any(|i| i.name() == name && i.dtype().tensor_type() == Some(TensorElementType::Int64));
    let value = if wide {
        Tensor::from_array((shape.to_vec(), vec![v]))
            .map_err(err)?
            .into()
    } else {
        Tensor::from_array((shape.to_vec(), vec![v as i32]))
            .map_err(err)?
            .into()
    };
    Ok(vec![(name.to_string(), value)])
}

/// Greedy transducer decoding; `hidden` is `dim` rows of `frames`.
fn transduce(
    decoder: &mut Session,
    hidden: &[f32],
    dim: usize,
    frames: usize,
    len: usize,
    classes: usize,
) -> Result<Vec<Token>, String> {
    let blank = classes - 1;
    let mut states: Vec<(String, Vec<usize>, Vec<f32>)> = decoder
        .inputs()
        .iter()
        .filter(|i| i.name().starts_with("input_states"))
        .map(|i| {
            let shape: Vec<usize> = i
                .dtype()
                .tensor_shape()
                .map(|s| s.iter().map(|&d| d.max(1) as usize).collect())
                .unwrap_or_default();
            let n = shape.iter().product();
            (i.name().to_string(), shape, vec![0.0; n])
        })
        .collect();
    let mut out: Vec<Token> = Vec::new();
    let (mut at, mut given) = (0, 0);
    while at < len {
        let frame: Vec<f32> = (0..dim).map(|d| hidden[d * frames + at]).collect();
        let last = out.last().map_or(blank, |tok| tok.0);
        let mut inputs = whole(decoder, "targets", &[1, 1], last as i64)?;
        inputs.extend(whole(decoder, "target_length", &[1], 1)?);
        let frame = Tensor::from_array(([1, dim, 1], frame)).map_err(err)?;
        inputs.push(("encoder_outputs".into(), frame.into()));
        for (name, shape, data) in &states {
            let state = Tensor::from_array((shape.clone(), data.clone())).map_err(err)?;
            inputs.push((name.clone(), state.into()));
        }
        let got = decoder.run(inputs).map_err(err)?;
        let (_, logits) = got["outputs"].try_extract_tensor::<f32>().map_err(err)?;
        if logits.len() <= classes {
            return Err("decoder shape".into());
        }
        let (tokens, durations) = logits.split_at(classes);
        let (id, step) = (best(tokens), best(durations));
        if id != blank {
            for (name, _, data) in &mut states {
                let name = name.replace("input", "output");
                let (_, new) = got[name.as_str()]
                    .try_extract_tensor::<f32>()
                    .map_err(err)?;
                if new.len() != data.len() {
                    return Err("decoder state shape".into());
                }
                data.copy_from_slice(new);
            }
            out.push((id, at..at + step.max(1)));
            given += 1;
        }
        if step > 0 || id == blank || given >= PER_FRAME {
            at += step.max(1);
            given = 0;
        }
    }
    Ok(out)
}

impl Speech {
    pub fn load(models: &Path, m: SpeechModel) -> Result<Self, String> {
        if !m.installed(models) {
            return Err(t("Модель распознавания не установлена").into());
        }
        let root = models.join(m.folder());
        let open = |i: usize| session(&root.join(m.files()[i].0));
        Ok(match m {
            SpeechModel::Russian => Self {
                net: Net::Ctc {
                    net: open(0)?,
                    mel: Mel::new(),
                },
                vocab: vocab(GIGAAM_VOCAB),
            },
            SpeechModel::Many => Self {
                net: Net::Tdt {
                    encoder: open(0)?,
                    decoder: open(1)?,
                    features: open(2)?,
                },
                vocab: vocab(&std::fs::read_to_string(root.join(MANY[3].0)).map_err(err)?),
            },
        })
    }

    /// Tokens of one chunk and the length of a frame in seconds.
    fn tokens(&mut self, pcm: &[f32]) -> Result<(Vec<Token>, f64), String> {
        let classes = self.vocab.len();
        match &mut self.net {
            Net::Ctc { net, mel } => {
                let (features, frames) = mel.features(pcm);
                let inputs = signal(net, vec![1, MELS, frames], features, frames)?;
                let out = net.run(inputs).map_err(err)?;
                let (dims, logits) = out[0].try_extract_tensor::<f32>().map_err(err)?;
                if dims.last() != Some(&(classes as i64)) {
                    return Err(tf("неожиданный ответ модели: {0}", &[("0", dims)]));
                }
                Ok((collapse(logits, classes, classes - 1), 0.04))
            }
            Net::Tdt {
                features,
                encoder,
                decoder,
            } => {
                let inputs = signal(features, vec![1, pcm.len()], pcm.to_vec(), pcm.len())?;
                let out = features.run(inputs).map_err(err)?;
                let (dims, data) = out[0].try_extract_tensor::<f32>().map_err(err)?;
                let len = out[1].try_extract_tensor::<i64>().map_err(err)?.1[0] as usize;
                let shape = dims.iter().map(|&d| d as usize).collect();
                let inputs = signal(encoder, shape, data.to_vec(), len)?;
                let out = encoder.run(inputs).map_err(err)?;
                let (dims, hidden) = out[0].try_extract_tensor::<f32>().map_err(err)?;
                let len = out[1].try_extract_tensor::<i64>().map_err(err)?.1[0] as usize;
                let &[_, dim, frames] = &dims[..] else {
                    return Err(tf("неожиданный ответ модели: {0}", &[("0", dims)]));
                };
                let (dim, frames) = (dim as usize, frames as usize);
                let len = len.min(frames);
                let tokens = transduce(decoder, hidden, dim, frames, len, classes)?;
                Ok((tokens, 0.08))
            }
        }
    }

    /// Words with times in seconds. `progress` gets the share done after every chunk and stops
    /// the work by returning false. Blocks: call off the UI thread.
    pub fn words(
        &mut self,
        pcm16k: &[f32],
        progress: impl Fn(f32) -> bool,
    ) -> Result<Vec<Word>, String> {
        let mut out = Vec::new();
        for c in chunks(pcm16k) {
            if !progress(c.start as f32 / pcm16k.len().max(1) as f32) {
                return Err(t("Распознавание отменено").into());
            }
            let pcm = &pcm16k[c.clone()];
            if pcm.len() < RATE / 10 || silent(pcm) {
                continue;
            }
            let (tokens, frame) = self.tokens(pcm)?;
            let from = c.start as f64 / RATE as f64;
            merge(&tokens, &self.vocab, frame, from, &mut out);
        }
        settle(&mut out, pcm16k.len() as f64 / RATE as f64);
        if !progress(1.0) {
            return Err(t("Распознавание отменено").into());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, rate: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * PI * hz * i as f32 / rate).sin() * 0.5)
            .collect()
    }

    #[test]
    fn mel_features_peak_at_the_tone() {
        let mel = Mel::new();
        assert_eq!(mel.bands.len(), MELS);
        assert!(mel.bands.iter().all(|(a, w)| a + w.len() <= BINS));
        let (f, frames) = mel.features(&sine(1000.0, 16_000.0, 16_000));
        assert_eq!((frames, f.len()), (99, 99 * MELS));
        let column: Vec<f32> = (0..MELS).map(|m| f[m * frames + 50]).collect();
        // 1000 Hz is 1000 mel, a band is 43.7 mel wide, the first centre is one band up.
        assert_eq!(best(&column), 22);
        assert_eq!(mel.features(&[0.0; 319]).1, 0);
        assert_eq!(mel.features(&[0.0; 320]).1, 1);
        assert!((mel.features(&[0.0; 320]).0[0] - 1e-9f32.ln()).abs() < 1e-3);
    }

    #[test]
    fn fft_matches_the_plain_sum() {
        let mel = Mel::new();
        let x: Vec<f32> = (0..FFT).map(|i| ((i * i) % 17) as f32 - 8.0).collect();
        let mut out = vec![(0.0, 0.0); FFT];
        fft(&x, 1, &mut out, &mel.twiddles);
        for k in [0, 1, 37, 160] {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, v) in x.iter().enumerate() {
                let (c, s) = mel.twiddles[i * k % FFT];
                re += v * c;
                im += v * s;
            }
            assert!((re - out[k].0).abs() < 0.05 && (im - out[k].1).abs() < 0.05);
        }
    }

    #[test]
    fn vocab_is_whole() {
        let v = vocab(GIGAAM_VOCAB);
        assert_eq!(v.len(), 257);
        assert_eq!((v[1].as_str(), v[256].as_str()), ("▁", "<blk>"));
    }

    #[test]
    fn ctc_collapses_repeats_with_times() {
        let steps = [2, 0, 0, 2, 0, 1, 1, 2];
        let logits: Vec<f32> = steps
            .iter()
            .flat_map(|&c| (0..3).map(move |i| if i == c { 0.0 } else { -9.0 }))
            .collect();
        assert_eq!(collapse(&logits, 3, 2), [(0, 1..3), (0, 4..5), (1, 5..7)]);
    }

    #[test]
    fn tokens_become_words() {
        let v = ["▁при", "вет", ",", "▁", "мир", ".", "▁—", "<unk>"].map(String::from);
        let ids = [0, 1, 2, 6, 7, 3, 4, 5];
        let tokens: Vec<Token> = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i * 2..i * 2 + 1))
            .collect();
        let mut out = Vec::new();
        merge(&tokens, &v, 0.04, 10.0, &mut out);
        merge(&tokens[..2], &v, 0.04, 11.0, &mut out);
        settle(&mut out, 11.2);
        let texts: Vec<&str> = out.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["привет, —", "мир.", "привет"]);
        assert!((out[0].start - 10.0).abs() < 1e-9 && (out[0].end - 10.37).abs() < 1e-9);
        assert!((out[1].start - 10.48).abs() < 1e-9 && (out[1].end - 10.77).abs() < 1e-9);
        assert!((out[2].end - 11.2).abs() < 1e-9);
    }

    #[test]
    fn long_audio_is_cut_in_the_silence() {
        let mut pcm = sine(300.0, 16_000.0, 60 * RATE);
        pcm[23 * RATE..23 * RATE + RATE / 5].fill(0.0);
        let c = chunks(&pcm);
        assert!(c[0].end >= 23 * RATE && c[0].end <= 23 * RATE + RATE / 5);
        assert!(c.iter().all(|r| r.len() <= 28 * RATE));
        assert!(c.windows(2).all(|p| p[0].end == p[1].start));
        assert_eq!(c.last().unwrap().end, pcm.len());
        assert_eq!(chunks(&[]).len(), 1);
        assert!(silent(&[0.0005; RATE]) && !silent(&pcm[..RATE]));
    }

    /// `SNAP_MODELS=<dir> SNAP_SPEECH_WAV=<16-bit 16 kHz mono> [SNAP_MANY=1]
    /// cargo test --release -p snapling-translate live_speech -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_speech() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k}"));
        let wav = std::fs::read(var("SNAP_SPEECH_WAV")).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let pcm: Vec<f32> = wav[data..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
            .collect();
        let rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
        assert_eq!((wav[22], rate), (1, 16_000), "channels, rate");
        let kind = if std::env::var("SNAP_MANY").is_ok() {
            SpeechModel::Many
        } else {
            SpeechModel::Russian
        };
        let mut speech = Speech::load(Path::new(&var("SNAP_MODELS")), kind).unwrap();
        let from = std::time::Instant::now();
        let words = speech.words(&pcm, |_| true).unwrap();
        let took = from.elapsed().as_secs_f64();
        for w in &words {
            println!("{:7.2} {:7.2} {}", w.start, w.end, w.text);
        }
        println!("x{:.1}", pcm.len() as f64 / RATE as f64 / took);
        assert!(!words.is_empty());
    }
}
