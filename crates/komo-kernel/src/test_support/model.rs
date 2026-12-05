//! 脚本化的 [`LlmClient`] / [`TurnDriver`]。

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::traits::*;

use crate::types::model::TokenUsage;
use crate::types::turn::{LlmError, Round, RoundInput, TurnRequest};

/// 按回合给定回复的 [`TurnDriver`]（§13.5「脚本化 driver」）。
pub struct ScriptedTurnDriver {
    rounds: std::collections::VecDeque<Result<Round, LlmError>>,
    usage: TokenUsage,
    /// 收到过哪些输入——断言"上一轮结果按 call_id 回传了"。与交出它的 [`ScriptedLlm`]
    /// 共用，driver 被 loop 拿走之后测试仍看得到。
    pub seen: Arc<Mutex<Vec<RoundInput>>>,
}

impl ScriptedTurnDriver {
    pub fn new(rounds: Vec<Round>) -> Self {
        Self {
            rounds: rounds.into_iter().map(Ok).collect(),
            usage: TokenUsage::default(),
            seen: Arc::default(),
        }
    }

    /// 脚本里插一个失败。
    pub fn with_error(mut self, error: LlmError) -> Self {
        self.rounds.push_back(Err(error));
        self
    }
}

#[async_trait]
impl TurnDriver for ScriptedTurnDriver {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        self.seen.lock().expect("脚本 driver").push(input);
        self.rounds
            .pop_front()
            .unwrap_or(Err(LlmError::Unknown("脚本已经演完了".into())))?
            .pipe_ok(&mut self.usage)
    }

    fn usage(&self) -> TokenUsage {
        self.usage
    }
}

trait PipeOk {
    fn pipe_ok(self, usage: &mut TokenUsage) -> Result<Round, LlmError>;
}

impl PipeOk for Round {
    fn pipe_ok(self, usage: &mut TokenUsage) -> Result<Round, LlmError> {
        usage.input = Some(usage.input.unwrap_or(0) + self.usage.input.unwrap_or(0));
        usage.output = Some(usage.output.unwrap_or(0) + self.usage.output.unwrap_or(0));
        Ok(self)
    }
}

/// 交出一串脚本化 driver 的 [`LlmClient`]。
#[derive(Clone)]
pub struct ScriptedLlm {
    scripts: Arc<Mutex<std::collections::VecDeque<Vec<Round>>>>,
    /// 收到过的请求——断言"每个 Run 固定了自己的模型配置快照"。
    pub requests: Arc<Mutex<Vec<TurnRequest>>>,
    /// 所有 driver 收到过的轮输入，按先后。
    pub inputs: Arc<Mutex<Vec<RoundInput>>>,
}

impl ScriptedLlm {
    /// 每次 `begin_turn` 取一段脚本；用完之后的 turn 一开口就报错。
    pub fn new(scripts: Vec<Vec<Round>>) -> Self {
        Self {
            scripts: Arc::new(Mutex::new(scripts.into_iter().collect())),
            requests: Arc::new(Mutex::new(Vec::new())),
            inputs: Arc::default(),
        }
    }

    /// 只有一段脚本的常用情形。
    pub fn once(rounds: Vec<Round>) -> Self {
        Self::new(vec![rounds])
    }
}

#[async_trait]
impl LlmClient for ScriptedLlm {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        self.requests.lock().expect("脚本模型").push(req);
        let rounds = self
            .scripts
            .lock()
            .expect("脚本模型")
            .pop_front()
            .unwrap_or_default();
        let mut driver = ScriptedTurnDriver::new(rounds);
        driver.seen = Arc::clone(&self.inputs);
        Ok(Box::new(driver))
    }
}
