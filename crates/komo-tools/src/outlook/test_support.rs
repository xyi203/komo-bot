//! 测试把微软的地址换成本机的假服务。整个测试进程一份。

use std::sync::OnceLock;

use super::Endpoints;

static ENDPOINTS: OnceLock<Endpoints> = OnceLock::new();

/// 登录服务换成 `<base>/login`，Graph 换成 `<base>/graph`。只认第一次。
pub fn use_microsoft_at(base: &str) {
    let url = |path: &str| format!("{base}/{path}").parse().expect("测试给的地址");
    let _ = ENDPOINTS.set(Endpoints {
        login: url("login"),
        graph: url("graph"),
    });
}

pub(super) fn endpoints() -> Option<Endpoints> {
    ENDPOINTS.get().cloned()
}
