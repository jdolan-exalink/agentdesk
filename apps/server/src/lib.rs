pub mod agent_dist;
pub mod ai_context;
pub mod api;
pub mod auth;
pub mod automation_ai;
pub mod config;
pub mod dist;
pub mod insights;
pub mod preventive;
pub mod relay;
pub mod rmm_ai_api;
pub mod scripts;
pub mod security;
pub mod ssh_vault;
pub mod state;
pub mod task_templates;
pub mod stun;
pub mod web;
pub mod web_icons;

use crate::state::AppState;
use axum::routing::{delete, get, patch, post};
use axum::Router;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

pub fn build_router(state: AppState) -> Router {
    Router::new()
        // Public Web Portal
        .route("/", get(web::landing_page))
        .route("/downloads", get(web::downloads_page))
        .route("/docs", get(web::docs_page))
        .route("/support", get(web::support_page))
        .route("/support/status", get(web::status_page))
        .route("/setup", get(web::setup_page))
        .route("/login", get(web::login_page))
        .route("/app", get(web::app_dashboard_page))
        // Health & Artifacts
        .route("/health/live", get(api::health_live))
        .route("/health/ready", get(api::health_ready))
        .route("/api/v1/downloads", get(api::list_downloads))
        .route("/downloads/file/{filename}", get(api::download_artifact_file))
        .route("/api/v1/updates/{product}", get(api::update_manifest))
        .route("/api/v1/server-dist", get(dist::server_dist_info))
        .route("/dist/server/{filename}", get(dist::server_dist_file))
        .route("/dist/install-server.sh", get(dist::install_script))
        .route("/dist/install-agent.sh", get(agent_dist::install_agent_script))
        .route("/dist/agent/{filename}", get(agent_dist::agent_binary))
        .route("/api/v1/agent-install", post(agent_dist::agent_install))
        .route("/api/v1/devices/{id}/ssh", post(agent_dist::device_ssh_tunnel))
        .route(
            "/api/v1/devices/{id}/ssh-credentials",
            get(ssh_vault::list_credentials).put(ssh_vault::save_credential),
        )
        .route("/api/v1/devices/{id}/ssh-credentials/reveal", post(ssh_vault::reveal_credential))
        .route("/api/v1/devices/{id}/ssh-credentials/{username}", axum::routing::delete(ssh_vault::delete_credential))
        // Setup & Auth
        .route("/api/v1/setup/status", get(auth::setup_status))
        .route("/api/v1/setup/bootstrap", post(auth::bootstrap))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/auth/me", get(auth::me))
        .route("/api/v1/auth/change-password", post(auth::change_password))
        // Enrollments & Devices & Instant Peer Registration
        .route("/api/v1/enrollments", get(api::list_enrollments).post(api::create_enrollment))
        .route("/api/v1/enrollments/{id}", delete(api::revoke_enrollment))
        .route("/api/v1/devices/enroll", post(api::enroll_device))
        .route("/api/v1/devices/heartbeat", post(api::device_heartbeat))
        .route("/api/v1/devices/assign", post(rmm_ai_api::assign_device))
        .route("/api/v1/devices/{id}", delete(api::delete_device))
        .route("/api/v1/devices/{id}/group", patch(api::update_device_group))
        .route("/api/v1/devices/{id}/appearance", patch(api::update_device_appearance))
        .route("/api/v1/devices/{id}/wol", post(api::wake_device))
        .route("/api/v1/devices", get(api::list_devices))
        .route("/api/v1/clients/register", post(api::quick_register_client))
        .route("/api/v1/clients/lookup", get(api::lookup_client_by_id))
        .route("/api/v1/clients/password", post(api::rotate_client_password))
        .route("/api/v1/clients/personal-password", post(api::set_personal_password))
        .route("/api/v1/sessions/connect-by-id", post(api::connect_by_id))
        // Device Groups & Sharing
        .route("/api/v1/groups", get(rmm_ai_api::list_groups).post(rmm_ai_api::create_group))
        .route("/api/v1/groups/{id}", patch(rmm_ai_api::update_group).delete(rmm_ai_api::delete_group))
        .route("/api/v1/groups/{id}/shares", post(rmm_ai_api::share_group))
        .route("/api/v1/groups/{id}/shares/{user_id}", delete(rmm_ai_api::unshare_group))
        // Address Book (Clientes Agendados)
        .route("/api/v1/address-book", get(api::list_address_book).post(api::create_address_book_entry))
        .route(
            "/api/v1/address-book/{id}",
            patch(api::update_address_book_entry).delete(api::delete_address_book_entry),
        )
        // Web Support & Tickets
        .route("/api/v1/support/requests", post(api::create_support_request))
        .route("/api/v1/support/requests/{code}/status", get(api::get_support_status))
        .route("/api/v1/support/requests/{code}/cancel", post(api::cancel_support_request))
        .route("/api/v1/tickets", get(api::list_tickets))
        .route("/api/v1/tickets/{id}/claim", post(api::claim_ticket))
        .route("/api/v1/tickets/{id}/close", post(api::close_ticket))
        .route("/api/v1/tickets/{id}/resolve", post(api::resolve_ticket))
        // Remote Sessions
        .route("/api/v1/sessions", get(api::list_sessions).post(api::create_session))
        .route("/api/v1/sessions/{id}/terminate", post(api::terminate_session))
        // Audit & SSE
        .route("/api/v1/audit", get(api::list_audit))
        .route("/api/v1/events", get(api::sse_events))
        // Users, RBAC & MFA TOTP
        .route("/api/v1/users", get(rmm_ai_api::list_users).post(rmm_ai_api::create_user))
        .route("/api/v1/users/{id}/role", patch(rmm_ai_api::update_user_role))
        .route("/api/v1/auth/mfa/setup", post(rmm_ai_api::mfa_setup))
        .route("/api/v1/auth/mfa/verify", post(rmm_ai_api::mfa_verify))
        // RMM Telemetry & Remote Terminal
        .route("/api/v1/devices/{id}/diagnostics", post(rmm_ai_api::run_device_diagnostic))
        .route("/api/v1/devices/{id}/telemetry", get(rmm_ai_api::list_device_telemetry))
        .route("/api/v1/devices/{id}/alerts", get(rmm_ai_api::list_device_alerts))
        .route("/api/v1/alerts/{id}/acknowledge", post(rmm_ai_api::acknowledge_device_alert))
        .route("/api/v1/alerts/feed", get(preventive::alerts_feed))
        .route("/api/v1/alerts/delete", post(preventive::delete_alerts))
        .route("/api/v1/alerts/{id}/ignore", post(preventive::ignore_alert))
        .route("/api/v1/devices/{id}/alert-ignores", get(preventive::list_alert_ignores).delete(preventive::clear_alert_ignores))
        .route("/api/v1/devices/{id}/live", get(preventive::device_live))
        .route("/api/v1/devices/{id}/report", get(preventive::device_report))
        .route("/api/v1/rmm/alert-settings", get(rmm_ai_api::get_rmm_alert_settings).put(rmm_ai_api::update_rmm_alert_settings))
        .route(
            "/api/v1/devices/{id}/command",
            get(rmm_ai_api::list_device_commands).post(rmm_ai_api::run_device_command),
        )
        // AI Copilot (ChatGPT OAuth PKCE / OpenAI / Ollama) & MCP
        .route("/api/v1/ai/settings", get(rmm_ai_api::get_ai_settings).put(rmm_ai_api::update_ai_settings))
        .route("/api/v1/ai/models", get(rmm_ai_api::list_ai_models))
        .route("/api/v1/ai/usage", get(rmm_ai_api::get_ai_usage))
        .route("/api/v1/ai/contexts", get(ai_context::get_contexts).put(ai_context::put_contexts))
        .route("/api/v1/ai/insights", get(insights::get_insights))
        .route("/api/v1/ai/insights/summary", post(insights::insights_summary))
        .route("/api/v1/ai/health-check", post(insights::health_check))
        .route("/api/v1/scripts", get(scripts::list_scripts).post(scripts::create_script))
        .route("/api/v1/scripts/generate", post(scripts::generate_script))
        .route("/api/v1/scripts/run", post(scripts::run_script))
        .route("/api/v1/scripts/{id}", axum::routing::put(scripts::update_script).delete(scripts::delete_script))
        .route("/api/v1/script-runs", get(scripts::list_runs))
        .route("/api/v1/script-runs/{id}", get(scripts::get_run))
        .route("/api/v1/script-schedules", get(scripts::list_schedules))
        .route("/api/v1/script-schedules/{id}", patch(scripts::update_schedule).delete(scripts::delete_schedule))
        .route("/api/v1/scripts/{id}/sign", post(scripts::sign_script))
        .route("/api/v1/task-templates", get(scripts::list_templates))
        .route("/api/v1/task-signers", get(scripts::list_signers).post(scripts::register_signer))
        .route("/api/v1/task-signers/{id}/endorse", post(scripts::endorse_signer))
        .route("/api/v1/task-signers/{id}", delete(scripts::revoke_signer))
        .route("/api/v1/script-runs/{id}/approve", post(scripts::approve_run))
        .route("/api/v1/script-runs/{id}/cancel", post(scripts::cancel_run))
        .route("/api/v1/script-runs/{id}/retry", post(scripts::retry_run))
        .route("/api/v1/alerts/{id}/remediate", post(scripts::remediate_alert))
        .route("/api/v1/automation/assistant", post(automation_ai::assistant))
        .route("/api/v1/automation/brief", get(automation_ai::brief))
        .route("/api/v1/automation/security", get(security::overview))
        .route("/api/v1/automation/brief/summary", post(automation_ai::brief_summary))
        .route("/api/v1/ai/oauth/start", get(rmm_ai_api::ai_oauth_start))
        .route("/api/v1/ai/oauth/device/start", post(rmm_ai_api::ai_oauth_device_start))
        .route("/api/v1/ai/oauth/callback", get(rmm_ai_api::ai_oauth_callback))
        .route("/api/v1/ai/oauth/complete", post(rmm_ai_api::ai_oauth_complete))
        .route("/api/v1/ai/oauth/disconnect", post(rmm_ai_api::ai_oauth_disconnect))
        .route("/api/v1/ai/chat", post(rmm_ai_api::ai_chat))
        .route("/api/v1/ai/sessions", get(rmm_ai_api::list_ai_chat_sessions))
        .route("/api/v1/ai/sessions/{session_id}/messages", get(rmm_ai_api::list_ai_chat_messages))
        .route("/api/v1/ai/execute-action", post(rmm_ai_api::ai_execute_approved_action))
        .route("/api/v1/mcp", post(rmm_ai_api::mcp_rpc_handler))
        // Calendar, Ticket Comments, CSV Reports & Docs
        .route("/api/v1/calendar", get(rmm_ai_api::list_calendar_events).post(rmm_ai_api::create_calendar_event))
        .route("/api/v1/calendar/{id}", delete(rmm_ai_api::delete_calendar_event))
        .route(
            "/api/v1/tickets/{id}/comments",
            get(rmm_ai_api::list_ticket_comments).post(rmm_ai_api::create_ticket_comment),
        )
        .route("/api/v1/reports/sessions.csv", get(rmm_ai_api::export_sessions_csv))
        .route("/api/v1/docs", get(rmm_ai_api::list_docs))
        .route("/api/v1/docs/{slug}", post(rmm_ai_api::upsert_doc).put(rmm_ai_api::upsert_doc))
        // WebSockets (Agent Control + Blind E2EE Relay)
        .route("/ws/agent", get(relay::ws_agent_handler))
        .route("/ws/relay/{session_id}", get(relay::ws_relay_handler))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
