// обертка над генератором аудио-сигнатуры Shazam из крейта songrec-lib:
// используем только построение сигнатуры из буфера PCM 16 kHz mono i16 без сетевого клиента и захвата с микрофона

use songrec::SignatureGenerator;

use crate::i18n;

/// частота дискретизации PCM, которую ожидает алгоритм Shazam
pub const SHAZAM_SAMPLE_RATE: u32 = 16_000;

/// готовая сигнатура для отправки в API Shazam
#[derive(Debug, Clone)]
pub struct AudioSignature {
    pub uri: String,
    pub sample_ms: u32,
}

/// генерирует data-URI сигнатуры Shazam из сэмплов PCM 16 kHz mono i16
pub fn generate_signature(pcm_i16: &[i16]) -> Result<AudioSignature, String> {
    if pcm_i16.is_empty() {
        return Err(i18n::t("backend.shazam.err_empty_audio"));
    }

    let decoded = SignatureGenerator::make_signature_from_buffer(pcm_i16);
    let uri = decoded
        .encode_to_uri()
        .map_err(|e| i18n::tf("backend.shazam.err_fingerprint", &[("err", &e)]))?;

    let sample_ms = ((pcm_i16.len() as u64 * 1000) / u64::from(SHAZAM_SAMPLE_RATE)) as u32;
    Ok(AudioSignature { uri, sample_ms })
}
