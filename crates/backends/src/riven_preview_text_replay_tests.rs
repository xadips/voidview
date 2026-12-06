//! Replay identical text-only OCR requests within the preview fixture tests.

use super::model;
struct ReplayText {
    engine: Box<dyn recognize::OcrEngine>,
    reads: Vec<(TextRequest, recognize::OcrOutput)>,
}

#[derive(PartialEq, Eq)]
struct TextRequest {
    width: u32,
    height: u32,
    stride: usize,
    format: recognize::PixelFormat,
    pixels: Vec<u8>,
    layout: recognize::Layout,
    charset: recognize::Charset,
    max_choices: u8,
}

impl recognize::OcrEngine for ReplayText {
    fn info(&self) -> &recognize::EngineInfo {
        self.engine.info()
    }

    fn recognize(
        &mut self,
        request: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        let _ = request;
        panic!("preview replay only supports text-only OCR")
    }

    fn recognize_text(
        &mut self,
        request: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        let key = TextRequest {
            width: request.image.width(),
            height: request.image.height(),
            stride: request.image.stride(),
            format: request.image.format(),
            pixels: (0..request.image.height())
                .flat_map(|y| request.image.row(y).iter().copied())
                .collect(),
            layout: request.layout,
            charset: request.charset.clone(),
            max_choices: request.max_choices,
        };
        if let Some((_, output)) = self.reads.iter().find(|(saved, _)| *saved == key) {
            return Ok(output.clone());
        }
        let output = self.engine.recognize_text(request)?;
        self.reads.push((key, output.clone()));
        Ok(output)
    }

    fn score_candidates(
        &mut self,
        request: &recognize::OcrRequest<'_>,
        candidates: &recognize::CandidateSet,
        subset: &[recognize::CandidateId],
    ) -> Result<Option<Vec<recognize::CandidateScore>>, recognize::OcrError> {
        let _ = (request, candidates, subset);
        panic!("preview replay does not support candidate scoring")
    }
}

pub(super) fn replay_model() -> Option<Box<dyn recognize::OcrEngine>> {
    Some(Box::new(ReplayText {
        engine: model()?,
        reads: Vec::new(),
    }))
}
