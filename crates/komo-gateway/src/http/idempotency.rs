pub use crate::service::idempotency::{Idempotency, body_hash};

use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::RequestKey;

use super::error::ApiResult;

impl Idempotency {
    pub fn lookup<T: serde::de::DeserializeOwned>(
        &self,
        key: Option<&RequestKey>,
        body: &ContentHash,
    ) -> ApiResult<Option<T>> {
        self.lookup_operation(key, body).map_err(Into::into)
    }
}
