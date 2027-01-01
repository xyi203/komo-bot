//! 网页管一个 bot 自己的技能与参考资料；文件在 [`crate::bot_files::own`]。

use std::io::{Error, ErrorKind};
use std::path::PathBuf;

use komo_kernel::protocol::http::{
    BotReferencesResponse, BotSkillPutRequest, BotSkillsResponse, ErrorCode,
};

use super::Bots;
use crate::bot_files::{bot_dir_of, own};
use crate::error::{OperationError, OperationResult};

fn dir_of(bots: &Bots, id: &str) -> OperationResult<PathBuf> {
    super::bots::profile_of(bots, id)?;
    Ok(bot_dir_of(&bots.base.snapshot(), id))
}

fn failure(error: Error) -> OperationError {
    let code = match error.kind() {
        ErrorKind::InvalidInput => ErrorCode::InvalidRequest,
        ErrorKind::AlreadyExists => ErrorCode::Conflict,
        ErrorKind::NotFound => ErrorCode::NotFound,
        _ => ErrorCode::Internal,
    };
    OperationError::new(code, error.to_string())
}

impl Bots {
    pub fn skills(&self, id: &str) -> OperationResult<BotSkillsResponse> {
        Ok(BotSkillsResponse {
            skills: own::skills(&dir_of(self, id)?),
        })
    }

    pub fn put_skill(
        &self,
        id: &str,
        name: &str,
        request: &BotSkillPutRequest,
    ) -> OperationResult<BotSkillsResponse> {
        own::put_skill(&dir_of(self, id)?, name, request).map_err(failure)?;
        self.skills(id)
    }

    pub fn delete_skill(&self, id: &str, name: &str) -> OperationResult<BotSkillsResponse> {
        own::delete_skill(&dir_of(self, id)?, name).map_err(failure)?;
        self.skills(id)
    }

    pub fn references(&self, id: &str) -> OperationResult<BotReferencesResponse> {
        Ok(BotReferencesResponse {
            files: own::references(&dir_of(self, id)?),
        })
    }

    pub fn put_reference(
        &self,
        id: &str,
        name: &str,
        bytes: &[u8],
    ) -> OperationResult<BotReferencesResponse> {
        own::put_reference(&dir_of(self, id)?, name, bytes).map_err(failure)?;
        self.references(id)
    }

    pub fn delete_reference(&self, id: &str, name: &str) -> OperationResult<BotReferencesResponse> {
        own::delete_reference(&dir_of(self, id)?, name).map_err(failure)?;
        self.references(id)
    }
}
