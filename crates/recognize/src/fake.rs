//! A scripted, deterministic engine for tests of code that sits on top of [`OcrEngine`]. It
//! touches no disk.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::candidates::{CandidateId, CandidateScore, CandidateSet};
use crate::engine::{
    Capabilities, Charset, EngineFactory, EngineInfo, Layout, OcrEngine, OcrError, OcrOutput,
    OcrRequest,
};
use crate::image::PixelFormat;

/// What a [`FakeEngine`] saw in one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub layout: Layout,
    pub charset: Charset,
}

impl RecordedRequest {
    fn of(request: &OcrRequest<'_>) -> Self {
        Self {
            width: request.image.width(),
            height: request.image.height(),
            format: request.image.format(),
            layout: request.layout,
            charset: request.charset.clone(),
        }
    }
}

type Scores = Result<Option<Vec<CandidateScore>>, OcrError>;

#[derive(Debug, Default)]
struct Script {
    queue: VecDeque<Result<OcrOutput, OcrError>>,
    default: Option<Result<OcrOutput, OcrError>>,
    scores: Option<Scores>,
    requests: Vec<RecordedRequest>,
}

use platform::lock;

/// Handle to the script behind a [`FakeEngine`] or a [`FakeFactory`]. Clones share one script.
#[derive(Debug, Clone, Default)]
pub struct FakeScript {
    inner: Arc<Mutex<Script>>,
}

impl FakeScript {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a response; queued responses are returned first, in order.
    pub fn push(&self, response: Result<OcrOutput, OcrError>) -> &Self {
        lock(&self.inner).queue.push_back(response);
        self
    }

    /// The response once the queue is empty. Without one, an empty queue is
    /// `OcrError::Engine("no scripted response")`.
    pub fn set_default(&self, response: Result<OcrOutput, OcrError>) -> &Self {
        lock(&self.inner).default = Some(response);
        self
    }

    /// Script `score_candidates`; without it the engine behaves like one that cannot score.
    pub fn set_scores(&self, scores: Result<Option<Vec<CandidateScore>>, OcrError>) -> &Self {
        lock(&self.inner).scores = Some(scores);
        self
    }

    /// Every request seen so far, across all engines sharing this script.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        lock(&self.inner).requests.clone()
    }
}

#[derive(Debug)]
pub struct FakeEngine {
    info: EngineInfo,
    script: FakeScript,
}

impl FakeEngine {
    pub fn new() -> Self {
        Self::with_script(FakeScript::new())
    }

    /// An engine that answers every request with `response`.
    pub fn always(response: Result<OcrOutput, OcrError>) -> Self {
        let engine = Self::new();
        engine.script.set_default(response);
        engine
    }

    pub fn with_script(script: FakeScript) -> Self {
        Self {
            info: EngineInfo {
                name: "fake",
                version: String::from("0"),
                model: String::from("scripted"),
                capabilities: Capabilities {
                    layout: true,
                    charset: true,
                    word_boxes: true,
                    choices: true,
                    candidate_scoring: false,
                },
            },
            script,
        }
    }

    pub fn script(&self) -> &FakeScript {
        &self.script
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.script.requests()
    }
}

impl Default for FakeEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl OcrEngine for FakeEngine {
    fn info(&self) -> &EngineInfo {
        &self.info
    }

    fn recognize(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
        let mut script = lock(&self.script.inner);
        script.requests.push(RecordedRequest::of(request));
        match script.queue.pop_front() {
            Some(response) => response,
            None => script
                .default
                .clone()
                .unwrap_or(Err(OcrError::Engine("no scripted response"))),
        }
    }

    fn score_candidates(
        &mut self,
        request: &OcrRequest<'_>,
        _candidates: &CandidateSet,
        _subset: &[CandidateId],
    ) -> Scores {
        let mut script = lock(&self.script.inner);
        script.requests.push(RecordedRequest::of(request));
        script.scores.clone().unwrap_or(Ok(None))
    }
}

/// Creates [`FakeEngine`]s that share one script, so a test can create the engine on another
/// thread and still inspect what it saw.
#[derive(Debug, Clone, Default)]
pub struct FakeFactory {
    script: FakeScript,
}

impl FakeFactory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn script(&self) -> &FakeScript {
        &self.script
    }
}

impl EngineFactory for FakeFactory {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn create(&self) -> Result<Box<dyn OcrEngine>, OcrError> {
        Ok(Box::new(FakeEngine::with_script(self.script.clone())))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::candidates::ScoreSource;
    use crate::engine::{OcrLine, OcrWord};
    use crate::image::{ImageView, PixelRect};

    fn output(text: &str) -> OcrOutput {
        let bbox = PixelRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        };
        OcrOutput {
            lines: vec![OcrLine {
                words: vec![OcrWord {
                    text: text.to_owned(),
                    confidence: 0.9,
                    bbox,
                    symbols: Vec::new(),
                }],
                bbox,
                confidence: 0.9,
            }],
            elapsed: Duration::ZERO,
        }
    }

    fn request(image: ImageView<'_>) -> OcrRequest<'_> {
        OcrRequest {
            image,
            layout: Layout::Sparse,
            charset: Charset::Digits,
            max_choices: 0,
        }
    }

    #[test]
    fn queue_then_default_and_requests_are_recorded() {
        let data = [0_u8; 12];
        let image = ImageView::gray(4, 3, &data).unwrap();
        let mut engine = FakeEngine::new();
        engine
            .script()
            .push(Ok(output("one")))
            .set_default(Ok(output("rest")));
        assert_eq!(engine.recognize(&request(image)).unwrap().text(), "one");
        assert_eq!(engine.recognize(&request(image)).unwrap().text(), "rest");
        assert_eq!(engine.recognize(&request(image)).unwrap().text(), "rest");
        let seen = engine.requests();
        assert_eq!(seen.len(), 3);
        assert_eq!(
            seen[0],
            RecordedRequest {
                width: 4,
                height: 3,
                format: PixelFormat::Gray8,
                layout: Layout::Sparse,
                charset: Charset::Digits,
            }
        );
    }

    #[test]
    fn an_unscripted_engine_reports_an_error() {
        let data = [0_u8; 4];
        let mut engine = FakeEngine::new();
        let err = engine
            .recognize(&request(ImageView::gray(2, 2, &data).unwrap()))
            .unwrap_err();
        assert_eq!(err, OcrError::Engine("no scripted response"));
    }

    #[test]
    fn scripted_errors_pass_through() {
        let data = [0_u8; 4];
        let mut engine = FakeEngine::always(Err(OcrError::ModelMissing));
        let err = engine
            .recognize(&request(ImageView::gray(2, 2, &data).unwrap()))
            .unwrap_err();
        assert_eq!(err, OcrError::ModelMissing);
    }

    #[test]
    fn score_candidates_defaults_to_none() {
        struct Bare(EngineInfo);
        impl OcrEngine for Bare {
            fn info(&self) -> &EngineInfo {
                &self.0
            }
            fn recognize(&mut self, _: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
                Err(OcrError::Engine("unused"))
            }
        }
        let data = [0_u8; 4];
        let image = ImageView::gray(2, 2, &data).unwrap();
        let set = CandidateSet::new(["Ash Prime Systems"]);
        let ids: Vec<CandidateId> = set.ids().collect();
        let mut bare = Bare(FakeEngine::new().info().clone());
        assert_eq!(bare.score_candidates(&request(image), &set, &ids), Ok(None));
        let mut fake = FakeEngine::new();
        assert_eq!(fake.score_candidates(&request(image), &set, &ids), Ok(None));
    }

    #[test]
    fn scripted_scores_are_returned() {
        let data = [0_u8; 4];
        let image = ImageView::gray(2, 2, &data).unwrap();
        let set = CandidateSet::new(["Ash Prime Systems"]);
        let ids: Vec<CandidateId> = set.ids().collect();
        let score = CandidateScore {
            id: ids[0],
            score: -1.5,
            source: ScoreSource::EngineLikelihood,
        };
        let mut engine = FakeEngine::new();
        engine.script().set_scores(Ok(Some(vec![score])));
        assert_eq!(
            engine.score_candidates(&request(image), &set, &ids),
            Ok(Some(vec![score]))
        );
    }

    #[test]
    fn a_factory_engine_works_on_another_thread_and_shares_its_script() {
        let factory = FakeFactory::new();
        factory.script().set_default(Ok(output("Forma Blueprint")));
        let dynamic: &dyn EngineFactory = &factory;
        assert_eq!(dynamic.name(), "fake");
        let text = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut engine = dynamic.create().unwrap();
                    let data = [0_u8; 6];
                    let image = ImageView::new(2, 1, 3, PixelFormat::Gray8, &data).unwrap();
                    engine.recognize(&request(image)).unwrap().text()
                })
                .join()
                .unwrap()
        });
        assert_eq!(text, "Forma Blueprint");
        let seen = factory.script().requests();
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].width, seen[0].height), (2, 1));
    }
}
