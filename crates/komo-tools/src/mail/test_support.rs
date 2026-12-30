//! 测试把 Google 的地址换成本机的假服务。整个测试进程一份。

use std::sync::OnceLock;

use super::gmail::Endpoints;

static ENDPOINTS: OnceLock<Endpoints> = OnceLock::new();

/// Gmail API 换成 `<base>/gmail/v1`，登录发现与刷新换成 `<base>/mcp` 那台。只认第一次。
pub fn use_google_at(base: &str) {
    let _ = ENDPOINTS.set(Endpoints {
        api: format!("{base}/gmail/v1").parse().expect("测试给的地址"),
        resource: format!("{base}/mcp"),
    });
}

pub(super) fn endpoints() -> Option<Endpoints> {
    ENDPOINTS.get().cloned()
}
