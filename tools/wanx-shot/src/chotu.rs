//! 英文神经语音：Chotu-TTS v0.3（ONNX int8 全量化权重随 exe 内嵌）。
//!
//! - 权重（约 1 MB 的 ONNX 模型 + 词表 + 单音色向量）直接内嵌进可执行文件，
//!   随安装包一起发布，运行时不下载、不需要额外模型文件；
//! - 推理复用 Windows 11 系统自带的 `onnxruntime.dll`（动态 FFI，不打包运行库）；
//! - 文本 → Kokoro 风格音素由内嵌的 `uccharan` 完成（与 Chotu-TTS 官方 G2P 一致），
//!   输出 24 kHz 单声道 float32 波形，由上层转成 16 位 PCM 播放。

use std::collections::HashMap;
use std::sync::OnceLock;

use uccharan::profile::Profile;
use uccharan::{Lang, Options, Phonemizer};

use crate::translate::ort::{self, OrtRuntime, Session, Value};

/// 随发布包内嵌的 Chotu-TTS v0.3 权重（Apache-2.0，KingNish/Chotu-TTS-v0.3）。
const MODEL_BYTES: &[u8] = include_bytes!("../assets/chotu/chotu_tts_v0_3_int8_all.onnx");
const VOCAB_JSON: &str = include_str!("../assets/chotu/vocab.json");
const VOICE_BYTES: &[u8] = include_bytes!("../assets/chotu/voices/af_heart.bin");

/// 随二进制分发的权重来源与许可证声明（保留在只读数据段中）。
#[allow(dead_code)]
const WEIGHTS_NOTICE: &str = include_str!("../assets/chotu/NOTICE.txt");

/// Chotu-TTS v0.3 输出采样率。
pub const SAMPLE_RATE: u32 = 24_000;

const VOICE_DIM: usize = 224;

const INPUT_NAMES: [&str; 12] = [
    "phoneme_chunk",
    "voice_vec",
    "commit_len",
    "enc_kv",
    "dec_kv",
    "enc_pos",
    "dec_pos",
    "stem_buf",
    "conv_buf",
    "phase_state",
    "ola_tail",
    "noise_pos",
];

const OUTPUT_NAMES: [&str; 10] = [
    "audio_chunk",
    "new_enc_kv",
    "new_dec_kv",
    "new_enc_pos",
    "new_dec_pos",
    "new_stem_buf",
    "new_conv_buf",
    "new_phase_state",
    "new_ola_tail",
    "new_noise_pos",
];

const ENC_KV_SHAPE: [i64; 6] = [4, 2, 1, 4, 60, 24];
const DEC_KV_SHAPE: [i64; 6] = [4, 2, 1, 4, 122, 40];
const STEM_BUF_SHAPE: [i64; 3] = [1, 88, 3];
const CONV_BUF_SHAPE: [i64; 3] = [1, 120, 90];
const OLA_TAIL_SHAPE: [i64; 2] = [1, 212];

/// 流式解码器状态（每次推理后由 `new_*` 输出整体替换）。
struct States {
    enc_kv: Vec<f32>,
    dec_kv: Vec<f32>,
    enc_pos: Vec<i64>,
    dec_pos: Vec<i64>,
    stem_buf: Vec<f32>,
    conv_buf: Vec<f32>,
    phase_state: Vec<f32>,
    ola_tail: Vec<f32>,
    noise_pos: Vec<i64>,
}

impl States {
    fn new() -> Self {
        Self {
            enc_kv: vec![0.0; ENC_KV_SHAPE.iter().product::<i64>() as usize],
            dec_kv: vec![0.0; DEC_KV_SHAPE.iter().product::<i64>() as usize],
            enc_pos: vec![0],
            dec_pos: vec![0],
            stem_buf: vec![0.0; STEM_BUF_SHAPE.iter().product::<i64>() as usize],
            conv_buf: vec![0.0; CONV_BUF_SHAPE.iter().product::<i64>() as usize],
            phase_state: vec![0.0],
            ola_tail: vec![0.0; OLA_TAIL_SHAPE.iter().product::<i64>() as usize],
            noise_pos: vec![0],
        }
    }
}

/// Chotu-TTS 英文合成引擎（会话常驻，由朗读工作线程独占使用）。
pub(crate) struct ChotuTts {
    rt: &'static OrtRuntime,
    session: Session,
    vocab: HashMap<char, i64>,
    voice: Vec<f32>,
    in_names: Vec<std::ffi::CString>,
    out_names: Vec<std::ffi::CString>,
}

impl ChotuTts {
    /// 加载内嵌权重并创建 ONNX 会话。
    pub(crate) fn new() -> Result<Self, String> {
        let rt = ort::runtime()?;
        let session = Session::load_from_bytes(MODEL_BYTES)?;
        let vocab = parse_vocab(VOCAB_JSON)?;
        let voice = parse_voice(VOICE_BYTES)?;
        let in_names = INPUT_NAMES
            .iter()
            .map(|name| std::ffi::CString::new(*name).unwrap())
            .collect();
        let out_names = OUTPUT_NAMES
            .iter()
            .map(|name| std::ffi::CString::new(*name).unwrap())
            .collect();
        Ok(Self {
            rt,
            session,
            vocab,
            voice,
            in_names,
            out_names,
        })
    }

    /// 将英文文本合成为 24 kHz 单声道 float32 波形。
    pub(crate) fn synthesize(&self, text: &str) -> Result<Vec<f32>, String> {
        let ipa = phonemize_english(text);
        let ids = self.phoneme_ids(&ipa)?;
        self.synthesize_ids(&ids)
    }

    fn phoneme_ids(&self, ipa: &str) -> Result<Vec<i64>, String> {
        let mut ids = Vec::with_capacity(ipa.len() + 2);
        ids.push(0i64); // BOS
        for ch in ipa.chars() {
            if let Some(&id) = self.vocab.get(&ch) {
                ids.push(id);
            }
        }
        ids.push(0i64); // EOS
        if ids.len() <= 2 {
            return Err("没有可朗读的英文音素".into());
        }
        Ok(ids)
    }

    /// 按流式分块提交音素：首块小步长降低首包延迟，后续逐步增大块长。
    fn synthesize_ids(&self, ids: &[i64]) -> Result<Vec<f32>, String> {
        let rt = self.rt;
        let mut voice_data = self.voice.clone();
        let v_voice = ort::tensor_f32(rt, &mut voice_data, &[1, VOICE_DIM as i64])?;
        let mut states = States::new();
        let mut out_samples: Vec<f32> = Vec::new();

        let mut pos = 0usize;
        let mut chunk = 2usize;
        let lookahead = 2usize;
        let growth = 8usize;
        while pos < ids.len() {
            let commit = chunk.min(ids.len() - pos);
            let end = (pos + commit + lookahead).min(ids.len());
            let mut chunk_data = ids[pos..end].to_vec();
            let mut commit_data = [commit as i64];
            let window_len = chunk_data.len() as i64;
            let v_chunk = ort::tensor_i64(rt, &mut chunk_data, &[1, window_len])?;
            let v_commit = ort::tensor_i64(rt, &mut commit_data, &[1])?;
            let v_enc_kv = ort::tensor_f32(rt, &mut states.enc_kv, &ENC_KV_SHAPE)?;
            let v_dec_kv = ort::tensor_f32(rt, &mut states.dec_kv, &DEC_KV_SHAPE)?;
            let v_enc_pos = ort::tensor_i64(rt, &mut states.enc_pos, &[1])?;
            let v_dec_pos = ort::tensor_i64(rt, &mut states.dec_pos, &[1])?;
            let v_stem = ort::tensor_f32(rt, &mut states.stem_buf, &STEM_BUF_SHAPE)?;
            let v_conv = ort::tensor_f32(rt, &mut states.conv_buf, &CONV_BUF_SHAPE)?;
            let v_phase = ort::tensor_f32(rt, &mut states.phase_state, &[1])?;
            let v_ola = ort::tensor_f32(rt, &mut states.ola_tail, &OLA_TAIL_SHAPE)?;
            let v_noise = ort::tensor_i64(rt, &mut states.noise_pos, &[1])?;
            let inputs: Vec<&Value> = vec![
                &v_chunk,
                &v_voice,
                &v_commit,
                &v_enc_kv,
                &v_dec_kv,
                &v_enc_pos,
                &v_dec_pos,
                &v_stem,
                &v_conv,
                &v_phase,
                &v_ola,
                &v_noise,
            ];
            let outs = ort::run(rt, &self.session, &self.in_names, &inputs, &self.out_names)?;
            drop(inputs);
            drop((
                v_chunk, v_commit, v_enc_kv, v_dec_kv, v_enc_pos, v_dec_pos, v_stem, v_conv,
                v_phase, v_ola, v_noise,
            ));

            let (audio, _) = ort::f32_data(rt, &outs[0])?;
            out_samples.extend_from_slice(&audio);
            let next = States {
                enc_kv: ort::f32_data(rt, &outs[1])?.0,
                dec_kv: ort::f32_data(rt, &outs[2])?.0,
                enc_pos: ort::i64_data(rt, &outs[3])?,
                dec_pos: ort::i64_data(rt, &outs[4])?,
                stem_buf: ort::f32_data(rt, &outs[5])?.0,
                conv_buf: ort::f32_data(rt, &outs[6])?.0,
                phase_state: ort::f32_data(rt, &outs[7])?.0,
                ola_tail: ort::f32_data(rt, &outs[8])?.0,
                noise_pos: ort::i64_data(rt, &outs[9])?,
            };
            drop(outs);
            states = next;

            pos += commit;
            chunk += growth;
        }
        drop(v_voice);
        if out_samples.is_empty() {
            return Err("Chotu-TTS 未生成音频".into());
        }
        Ok(out_samples)
    }
}

fn phonemizer() -> &'static Phonemizer {
    static G2P: OnceLock<Phonemizer> = OnceLock::new();
    G2P.get_or_init(Phonemizer::new)
}

/// 英文文本 → Kokoro 风格音素串（与 Chotu-TTS 官方前端 `uccharan` 一致）。
pub(crate) fn phonemize_english(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let opt = Options::new(Lang::EnUs);
    phonemizer().render(text, &opt, Profile::Kokoro, true)
}

fn parse_vocab(json: &str) -> Result<HashMap<char, i64>, String> {
    let raw: HashMap<String, u32> =
        serde_json::from_str(json).map_err(|e| format!("Chotu 词表解析失败：{e}"))?;
    let mut map = HashMap::with_capacity(raw.len());
    for (key, id) in raw {
        if let Some(ch) = key.chars().next() {
            if key.chars().count() == 1 {
                map.insert(ch, id as i64);
            }
        }
    }
    if map.is_empty() {
        return Err("Chotu 词表为空".into());
    }
    Ok(map)
}

fn parse_voice(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if bytes.len() != VOICE_DIM * 4 {
        return Err(format!("Chotu 音色向量长度异常：{} 字节", bytes.len()));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_g2p_matches_chotu_kokoro_symbols() {
        assert_eq!(phonemize_english("hello"), "həlˈO");
        assert_eq!(phonemize_english("water"), "wˈɔTəɹ");
        assert_eq!(phonemize_english("thank you"), "θˈæŋk ju");
        assert!(!phonemize_english("artificial intelligence").is_empty());
        assert_eq!(phonemize_english("   "), "");
    }

    #[test]
    fn embedded_vocab_and_voice_decode() {
        let vocab = parse_vocab(VOCAB_JSON).unwrap();
        assert_eq!(vocab.get(&'h'), Some(&50));
        assert_eq!(vocab.get(&'ˈ'), Some(&156));
        assert_eq!(vocab.get(&'O'), Some(&31));
        let voice = parse_voice(VOICE_BYTES).unwrap();
        assert_eq!(voice.len(), VOICE_DIM);
        assert!(voice.iter().any(|v| v.abs() > 1e-6));
    }

    #[test]
    fn chotu_synthesizes_english_audio() {
        let tts = ChotuTts::new().expect("加载内嵌 Chotu-TTS 模型");
        let audio = tts.synthesize("hello").expect("合成 hello");
        assert!(audio.len() > SAMPLE_RATE as usize / 2, "音频过短：{}", audio.len());
        assert!(audio.len() < SAMPLE_RATE as usize * 5, "音频过长：{}", audio.len());
        let peak = audio.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let rms = (audio.iter().map(|v| v * v).sum::<f32>() / audio.len() as f32).sqrt();
        assert!(peak.is_finite() && peak > 0.05, "峰值异常：{peak}");
        assert!(rms > 0.005, "能量过低：{rms}");
    }
}
