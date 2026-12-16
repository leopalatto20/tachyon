mod cache_job_token;
mod github_hmac;
mod handle_inertia_requests;
mod tailscale;

pub use cache_job_token::{
    CacheJobClaims, CacheJobTokenError, CacheJobTokenState, CacheJobTokenVerifier, CacheTokenAuthMode,
    cache_job_token_middleware, extract_bearer_token,
};
pub use github_hmac::{
    GITHUB_SIGNATURE_256_HEADER, GitHubHmacError, GitHubHmacState, github_hmac_middleware, sign_github_payload,
    verify_github_signature,
};
pub use handle_inertia_requests::HandleInertiaRequests;
pub use tailscale::{
    TAILSCALE_USER_LOGIN_HEADER, TailscaleAuthError, TailscaleAuthPolicy, TailscaleIdentity,
    authenticate_tailscale_request, tailscale_auth,
};
