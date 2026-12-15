//! Bounded retries for the tester's read-only HTTP requests.

use alloy_json_rpc::{RequestPacket, ResponsePacket};
use alloy_provider::{network::AnyNetwork, RootProvider};
use alloy_rpc_client::RpcClient;
use alloy_transport::TransportError;
use tokio::time::{sleep, Duration, Sleep};
use tower::{
    retry::{Policy, RetryLayer},
    util::BoxCloneSyncServiceLayer,
};
use tracing::warn;
use url::Url;

pub(super) fn provider(url: Url) -> RootProvider<AnyNetwork> {
    // Alloy transports require a boxed response future.
    let layer = BoxCloneSyncServiceLayer::new(RetryLayer::new(TransientRetry::default()));
    let client = RpcClient::builder().layer(layer).http(url);
    RootProvider::new(client)
}

// Tower clones the policy for each request, so concurrent calls have independent budgets.
#[derive(Clone, Default)]
struct TransientRetry {
    retries: usize,
}

impl Policy<RequestPacket, ResponsePacket, TransportError> for TransientRetry {
    type Future = Sleep;

    fn retry(
        &mut self,
        request: &mut RequestPacket,
        result: &mut Result<ResponsePacket, TransportError>,
    ) -> Option<Sleep> {
        let method = request.method_names().next();
        let error = match result {
            Ok(_) if self.retries > 0 => {
                warn!(?method, retries = self.retries, "RPC transport recovered");
                return None;
            }
            Err(TransportError::Transport(error)) => error,
            _ => return None,
        };
        let delay = *[1, 3].get(self.retries)?;
        let reason = match error.as_http_error() {
            Some(http) if matches!(http.status, 502..=504) => "gateway error",
            _ => {
                let err = error.as_custom()?.downcast_ref::<reqwest::Error>()?;
                if err.is_timeout() {
                    "timeout"
                } else if err.is_connect() {
                    "connection failure"
                } else {
                    return None;
                }
            }
        };
        self.retries += 1;
        warn!(?method, reason, delay_secs = delay, "retrying RPC request");
        Some(sleep(Duration::from_secs(delay)))
    }

    fn clone_request(&mut self, request: &RequestPacket) -> Option<RequestPacket> {
        Some(request.clone())
    }
}
