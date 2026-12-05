# Python 0.1.0 / Rust parity (OSS-56)

The reference is the **published** `v0.1.0` wheel, not an import of this checkout:

* URL: https://github.com/Acture/devtunnel-service/releases/download/v0.1.0/devtunnel_service-0.1.0-py3-none-any.whl
* SHA-256: `5f5486574735641a78a8e4e96442fd9ab37502b7354f1a38b7f22c4b09f4db1e`
* Install in a separate environment with `uv pip install --no-index --no-deps --python /path/to/reference/python /path/to/wheel`.
* Run `python3 packaging/parity-check.py --python /path/to/reference/python --rust /path/to/current/devtunnel-service --report /path/to/parity.json`.

The script requires Linux and `systemd-analyze`. Installation is mandatory, not a
skipped optional check. A temporary PATH intercepts **every** `systemctl` call;
`systemd-analyze --user verify` validates real units using a private runtime
directory, without starting or changing a user manager. Child HOME/XDG/cache
paths are private; the parent environment is never changed. Both programs run
against the same absolute paths, so outputs and file bytes need no path masking.
Python runs with `-I` from outside the checkout; its installed version and
site-packages location are checked. Subprocesses have a 20-second bound.

The Rust CI matrix now runs this comparison on both native Linux runners after
the existing fmt, strict Clippy and default tests, using the pinned wheel and a
fresh `cargo build --locked`. The JSON artifact records each actual command
result, written-file hashes and intercepted systemctl calls. Existing release
dependencies and security gates are retained. Local WSL testing is not evidence
that the new remote/native ARM64 jobs have run.

## Explicit differences

These are existing behavior at the reviewed OSS-330 baseline, not changes made
to force a comparison to pass. No arbitrary whitespace, paths, JSON order,
warnings, or exit statuses are normalized.

| ID | Exact scope and reason | Enforcement |
| --- | --- | --- |
| D1 | Rust omits `Environment=PYTHONDONTWRITEBYTECODE=1` in the two service units: it is not a Python process. | Require exactly two occurrences in Python dry-run, one per Python service file (including backups), zero in Rust; remove only this exact line before byte comparison. Timer and JSON bytes compare unchanged. |
| D2 | clap and argparse render help/usage differently. With no command clap prints usage without an `error:` line. | Both help paths exit 0 with no stderr; all sampled invalid invocations exit 2 with empty stdout. Operational failures still require matching exit 1 and one-line exception prefix. |
| D3 | Rust is version 0.2.0, Python reference is 0.1.0. Python module entry and Python Debian version metadata remain Python-specific. | Exact version strings, Rust `tests/cli.rs::version`, existing Python release test. |
| D4 | Rust supports explicit anonymous opt-in and defaults an absent `allow_anonymous` to false; Python 0.1.0 requires explicit false and lacks the CLI flag. | Explicit differential cases assert each version's exit/prefix; Rust unit tests enforce warning, config and ACL semantics. Null/string/number remain rejected by both. This work does not alter the established opt-in policy. |
| D5 | OSS-79 moved reads/hosting to SDK. Python uses `show`/`access`/`host`; Rust uses CLI `token` and SDK requests. `deploy --start` says `host readiness` instead of `CLI readiness`. | Only the exact initial readiness sentence is adapted for start-output comparison. CLI failure prefixes/exits and secret suppression are still checked. `host`/`doctor` runtime output is not compared across implementations, as required by the ticket. |
| D6 | Rust also rejects a Cargo target entry point; Python knows Python checkout/editable/cache environments. JSON/OS/parser error wording is language-specific. | Existing Rust persistence tests retained; operational error **prefix**, line count and exit are compared, as specified, not arbitrary full diagnostic text. |

## All 50 Python test behaviors

Names below are the actual `test_…` methods in `test_service.py` (49) and
`test_release.py` (1). Rust paths name existing tests unless stated otherwise.
This is a behavior mapping, not a promise of one Rust function per Python
function. No existing tests were deleted or disabled.

| Python class / test | Rust coverage / justified difference |
| --- | --- |
| ConfigTests / valid | config::tests::valid; black-box config failures and successful deployed JSON |
| ConfigTests / tunnel_id_cannot_be_flag_or_shell_command | config::tests::tunnel_id_cannot_be_flag_or_shell_command |
| ConfigTests / binary_must_be_absolute | config::tests::binary_must_be_absolute |
| ConfigTests / ports | config::tests::ports |
| ConfigTests / identity_is_not_required | config::tests::valid (no identity field); real SDK action fixture |
| ConfigTests / legacy_identity_field_is_unused | config::tests::legacy_identity_field_is_unused; black-box legacy config |
| ConfigTests / anonymous_must_be_explicit_false | config::tests::allow_anonymous_is_an_optional_boolean; D4 explicitly tested |
| RemoteTests / private_remote | remote::tests::private_remote; new HTTP/HTTPS doctor/renew integration |
| RemoteTests / missing_acl_fails_closed | remote::tests::missing_acl_fails_closed, malformed_acl_does_not_deserialize; new management matrix |
| RemoteTests / anonymous_allow_rejected | remote::tests::anonymous_allow_rejected_at_tunnel_and_port_level |
| RemoteTests / anonymous_deny_is_not_a_grant | remote::tests::anonymous_deny_is_not_a_grant |
| RemoteTests / extra_or_missing_ports | remote::tests::empty_extra_missing_or_duplicate_ports; new management matrix |
| RemoteTests / malformed_port_inventory | remote::tests::empty_extra_missing_or_duplicate_ports; actual SDK rejects string/bool/null inventory in new matrix |
| RemoteTests / inline_port_anonymous_acl | remote::tests::anonymous_allow_rejected_at_tunnel_and_port_level; new management matrix |
| RemoteTests / inspect_uses_actual_cli_schema_and_flag | D5: new fake_management exact GET path/query/authorization/body checks replace obsolete show/access argv |
| RemoteTests / port_acl_anonymous_blocks | remote::tests::anonymous_allow_rejected_at_tunnel_and_port_level; actual HTTPS port ACL case |
| RemoteTests / unknown_schemas_block | remote::tests::malformed_acl_does_not_deserialize; new malformed JSON/unknown ACE HTTP cases |
| RemoteTests / cli_failure_does_not_expose_output | credentials::tests::failure_never_exposes_cli_output; black-box exit 3 and -9 with secret stdout/stderr |
| RemoteTests / renew_checks_before_update | host::tests::renew_validates_first; new HTTPS failures assert no update process |
| RemoteTests / actions_never_login_or_logout | D5: new doctor/renew exact packaging/fake-devtunnel call logs; host registration and shutdown logs contain token only |
| RemoteTests / auth_failure_does_not_attempt_relogin_or_host | new management 401/403 initial action failures assert GET only, no ports/endpoint/update; credential black box |
| CommandLineTests / version_and_help_need_no_system_access | tests/cli.rs::help_needs_no_system_access; black-box help/version with no writes/subprocess log |
| CommandLineTests / version_output | tests/cli.rs::version; exact versions, D3 |
| CommandLineTests / command_is_required | main::tests::grammar_matches_argparse; black-box exit 2, D2 |
| CommandLineTests / main_reports_errors_in_one_line | tests/cli.rs failures; black-box JSON/Unicode/path/config/CLI errors |
| CommandLineTests / python_module_entry | D3: Python still uses installed `-I -m devtunnel_service`; Rust executable tested directly |
| DeploymentTests / does_not_shadow_system_units | deploy::tests::does_not_shadow_system_units; black-box loaded system-unit case |
| DeploymentTests / failed_system_inventory_does_not_write | deploy::tests::failed_system_inventory_does_not_write; black-box empty/error inventory |
| DeploymentTests / does_not_overwrite_unmanaged_user_unit | deploy::tests::does_not_overwrite_unmanaged_user_unit; black-box sentinel preserved |
| DeploymentTests / installs_private_config_and_units | deploy::tests::installs_private_config_and_units; black-box exact JSON/unit/file modes and directory 0700 |
| DeploymentTests / no_implicit_creation_or_anonymous | deploy::tests::no_implicit_creation_or_anonymous; exact unit bytes after D1 |
| DeploymentTests / units_run_installed_command_without_checkout | deploy::tests::units_run_installed_command_without_checkout; black-box explicit persistent entry |
| DeploymentTests / units_do_not_configure_authentication | deploy::tests::units_do_not_configure_authentication |
| DeploymentTests / instance_name_validation | deploy::tests::instance_name_validation; black-box invalid name |
| DeploymentTests / quote_systemd_specifiers_and_spaces | deploy::tests::quote_systemd_specifiers_and_spaces; black-box spaces, percent, quotes, Unicode and control refusal |
| DeploymentTests / private_atomic_write | deploy::tests::private_atomic_write, private_write_leaves_no_temporary_file_on_failure; black-box reinstall/backups |
| DeploymentTests / dry_run_has_no_writes_or_subprocesses | deploy::tests::dry_run_has_no_writes_or_subprocesses; black-box no config/systemctl log |
| DeploymentTests / entry_point_defaults_to_command_on_path | deploy::tests::entry_point_defaults_to_command_on_path |
| DeploymentTests / missing_entry_point_is_explicit | deploy::tests::missing_entry_point_is_explicit |
| DeploymentTests / uvx_cache_entry_is_refused | deploy::tests::uvx_cache_entry_is_refused; tests/deploy.rs::uv_cache_entry_point_is_noted_then_refused |
| PersistenceTests / temporary_directory_is_transient | deploy::tests::temporary_directory_is_transient |
| PersistenceTests / cache_directories_are_transient | deploy::tests::cache_directories_are_transient |
| PersistenceTests / tool_environment_link_is_persistent | deploy::tests::tool_environment_link_is_persistent |
| PersistenceTests / editable_install_is_refused | deploy::tests::editable_install_is_refused |
| PersistenceTests / checkout_environment_is_refused | deploy::tests::checkout_environment_is_refused |
| PersistenceTests / relocated_uv_cache_is_refused | deploy::tests::relocated_uv_cache_is_refused |
| PersistenceTests / link_into_cache_is_refused | deploy::tests::link_into_cache_is_refused |
| PersistenceTests / entry_point_keeps_stable_link | deploy::tests::entry_point_keeps_stable_link |
| SystemdTests / systemd_accepts_rendered_units | deploy::tests::systemd_accepts_rendered_units; mandatory real systemd-analyze in parity script |
| ReleaseTests / debian_package_has_the_python_version | D3: existing Python packaging test retained; Rust CLI/version and musl/version CI checks cover Rust version |

## Management coverage and boundary

`src/fake_management.rs` compiles only under `cfg(test)`. The server binds
127.0.0.1 on an ephemeral port and has no forwarding implementation. The client
maps `cp.localhost` to that socket, disables proxies and redirects, and trusts
a runtime-generated test certificate added to its trust store; verification
is never disabled. Socket reads/writes and client calls are bounded. Synthetic
CLI tokens, IDs and responses are used throughout. The retained request trace
contains method, path/query, headers, body, and the supplied response.

The same action entry used by production reads the real config and invokes
`packaging/fake-devtunnel` for token/update; only the SDK transport destination
and output sink are injected. Actual SDK deserialization, remote validation,
auth caching, port registration, endpoint registration, shutdown and
unregister run unchanged. Failure cases assert no update/port/endpoint side
effects. Auth rotation tests distinguish the initial token from subsequent auth.
This extends the OSS-330 SDK error-retention tests rather than repeating their
Display/source/body preservation matrix.

Tests using the real signal-aware action entry share a test-only async mutex with
the existing process-wide SIGTERM/SIGINT test. This prevents that test's signals
from cancelling another test's action; it does not alter production signal
handling or serialize unrelated tests.

Management action tests are in-process and assert returned errors and output;
process exit codes are tested by the independent executable/wheel black box.
The endpoint response deliberately fails before any relay connection, then the
real host loop is cancelled and its DELETE checked. This is **not** a cloud
relay, SSH/WebSocket end-to-end test or a production daemon/service test. Existing
SDK encrypted forwarding/security tests and host state-machine tests remain.

## Dependency integration

This round has **no textual merge conflict** (本轮无文本冲突): it appends to the
reviewed OSS-330 head, not to the unavailable historical OSS-56 patch. Preserve
the local tunnels/russh patches, root+SDK default-members, russh exclusion,
resolver 3, MSRV 1.89, security versions and audit policy. The only requested
manifest additions are direct dev dependencies on the already-locked openssl
and reqwest packages for the real loopback TLS fixture. Cargo.lock must add only
those root dependency edges; do not update versions or add ignores.

No Config fields are added. OSS-6 remains separate and must later re-review
credential/config changes against this action-entry injection and parity suite.
This document and local passing tests are not independent approval of the new
head or authorization to merge/release.
