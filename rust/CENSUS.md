# Ghost host — incumbent service census

Stage 1 deliverable A of the Ghost Rust programme (Owner commission
2026-12-03). This census enumerates, per incumbent service, the
management surface, the config surface, and what the stage-1 control
plane must observe and may need to act on.

## Method and sources

- Read on primo from the mirror `~/.GH/Qompass/ghost` (branch `main`,
  HEAD `4de2d29` at census time), read-only. 58 files: 40 under
  `etc/`, 15 NixOS modules under `ghost/`, the module assembly and
  option surface in `default.nix` (117 `mkOption` declarations under
  `options.ghost.*`), and 2 imapsieve scripts.
- Clean-room rule applied throughout: sources are the Owner's own
  configuration and published interface documentation. No incumbent
  service source code was read.
- Secret hygiene: config files were passed through a redaction filter
  on primo before transfer. This census names secret-bearing *keys*
  and file paths only; it never quotes a secret value. Findings are
  flagged per service and summarised in §12.

## The two-configuration-generations finding

The repo carries **two complete configuration generations** for the
mail stack, and the census records both:

- **Generation N** — the NixOS module system: `default.nix` +
  `ghost/*.nix`, options under `ghost.*`, evaluated by the repo
  flake, exercised by NixOS VM tests (`tests/{clamav,external,
  internal,ldap,multi,ntranch,qompass}.nix` × nixpkgs unstable and
  25.05). Auth is passwd-file based (generated at service start);
  listeners use the non-standard port set 2525/1587/1465/1143/1993/
  1110/1995/5190 (see `ghost/networking.nix`).
- **Generation D** — a Debian-style snapshot under `etc/`: dovecot
  and postfix authenticate and resolve maps against a MariaDB
  `postfix` database (postfixadmin-shaped schema: `mailbox`,
  `alias`, `alias_domain`, `domain` tables); standard ports
  (25/26/465/587, 110/143); rspamd reached over TCP 11332/11334;
  nginx + PHP-FPM webmail on top.

Which generation is live on the host **cannot be determined from the
repo alone** — recorded as open dependency OD-4 in SPEC.md. The
control plane's adapters must therefore treat endpoint facts
(socket vs TCP, port set, auth backend) as configuration, not as
constants. Material divergences:

| Aspect | Generation N (Nix modules) | Generation D (`etc/`) |
|---|---|---|
| Dovecot auth | passwd-file generated into `/run/dovecot2/passwd` (+ optional LDAP) | SQL (`dovecot-sql.conf.ext`) vs MariaDB `postfix` DB |
| Dovecot ports | IMAP 1143, IMAPS 1993, POP3 1110, POP3S 1995 | IMAP 143, POP3 110 (login services in `dovecot.conf`) |
| Postfix maps | `hash:` files under `/var/lib/postfix/conf/` generated from `ghost.loginAccounts` | `proxy:mysql:` maps under `etc/postfix/sql/` |
| Postfix → rspamd | milter unix socket `/run/rspamd/rspamd-milter.sock` | milter `inet:127.0.0.1:11332`, `milter_default_action = tempfail` |
| Postfix → dovecot SASL | unix `/run/dovecot2/auth` | unix `/var/spool/postfix/private/auth` |
| Quota policy check | unix `/run/dovecot2/quota-status` | `inet:127.0.0.1:12340` |
| LMTP | unix `/run/dovecot2/dovecot-lmtp` | unix `/var/spool/postfix/private/dovecot-lmtp` |
| ClamAV endpoint | unix `/run/clamav/clamd.sock` | unix `/var/run/clamav/clamd.ctl` |
| Mail encryption at rest | not in module config | `mail_crypt` plugin with global key pair (paths in `dovecot.conf`) |
| Full-text search | fts-flatcurve (optional, module) | not present |
| DKIM keys | generated per domain at rspamd start (`rspamadm dkim_keygen`) into `cfg.dkimKeyDirectory` | static key files `/var/lib/rspamd/dkim/qompass.ai-{rsa,ed25519}`, selectors `20211204-rsa` / `20211204-ed25519` |

## 1. Dovecot (IMAP/POP3/LMTP/ManageSieve)

**Management surface (as configured).**

- `doveadm` — the documented admin CLI (kick, who, quota, expunge,
  index, sync, reload semantics); the control plane's dovecot
  adapter wraps this class of operation. (Interface of record:
  published dovecot documentation; the config below evidences the
  server-side endpoints it drives.)
- Auth service sockets consumed by other services:
  `auth-userdb` unix listener (mode 0666, user postfix — generation
  D), `/var/spool/postfix/private/auth` (D), `/run/dovecot2/auth`
  (N, mode 0660, postfix user/group). Postfix SASL and Prosody IMAP
  auth both depend on these.
- Quota-status policy service: unix listener `quota-status`
  (N, user postfix) and `inet` port 12340 (D,
  `executable = quota-status -p postfix`). Postfix queries it per
  recipient.
- Auth inet listener port 12345 (D only).
- Dict proxy `lastlogin` → SQL dict (`dovecot-dict-sql.conf.ext`),
  key pattern `last-login/%u`, table `mailbox.last_login`.
- LMTP unix listeners (both generations, paths per table above);
  postfix `virtual_transport` points here.
- ManageSieve protocol listener (N: port 5190 firewall-opened when
  `enableManageSieve`; D: `protocols = "imap pop3 lmtp sieve"`).
- imapsieve pipe bins: moving mail into/out of Junk pipes to
  `rspamd-learn-spam.sh` / `rspamd-learn-ham.sh`, which exec
  `rspamc -h /run/rspamd/worker-controller.sock learn_spam|learn_ham`
  (N; scripts in `ghost/dovecot/imap_sieve/`).
- systemd unit `dovecot2.service` with a `preStart` that (N)
  regenerates `/run/dovecot2/passwd` + `userdb` from
  `ghost.loginAccounts` password-hash files, creates the mail
  directory (umask 007, mode 02770), and orders after certificate
  provisioning.

**Config surface.**

- N: `ghost/dovecot.nix` → `services.dovecot2.*`: `enableImap(Ssl)`,
  `enablePop3(Ssl)`, `enableQuota`, `mailLocation` (maildir under
  `cfg.mailDirectory`, optional `:INDEX=` dir, `:LAYOUT=fs`,
  `:UTF-8`), `sslServerCert/Key` (from the certificate scheme in
  `ghost/common.nix`), sieve plugin settings
  (`sieve = file:<sieveDirectory>/%{user}/scripts;active=...`),
  mailbox set from `cfg.mailboxes` (exactly one `Junk` special-use
  mailbox asserted), FTS flatcurve plugin settings, memory limits
  (`imapMemoryLimit`, `lmtpMemoryLimit`, `quotaStatusMemoryLimit`),
  `maxConnectionsPerUser`, `recipientDelimiter`,
  `lmtpSaveToDetailMailbox`; extraConfig sets `ssl = required`,
  `ssl_min_protocol = TLSv1.2`, `auth_mechanisms = plain login`.
- D: `etc/dovecot/dovecot.conf` (186 lines): `mail_location =
  maildir:/var/mail/vmail/%d/%n`, plugins `mail_crypt quota zlib`,
  `quota_rule = *:bytes=50M`, `ssl_min_protocol = TLSv1.2`, cipher
  and curve lists, per-service listener blocks, passdb/userdb SQL
  drivers, namespace with Drafts/Junk/Trash(autoexpunge 30d)/Sent
  special-use mailboxes.
- SQL: `etc/dovecot/dovecot-sql.conf.ext` (`password_query`,
  `user_query`, `iterate_query` against `mailbox`), and
  `dovecot-dict-sql.conf.ext` (last-login map).

**Control plane.** Observe: service state, listener set, session
counts (`doveadm who` class), per-user quota usage, auth failure
rates, LMTP delivery health, dict/last-login freshness. Act
(approval-gated): reload, user kick, quota recalculation, index
rebuild, expunge — all `doveadm`-class operations via the adapter.

**Secrets flagged.** `dovecot-sql.conf.ext` `connect` string embeds
a `password` for DB user `postfix_readonly` — **live value present
in the repo** (redacted before transfer). `dovecot-dict-sql.conf.ext`
`connect` embeds a `password` for DB user `postfix` — **live value
present in the repo**. `mail_crypt_global_private_key` and
`ssl_key` in `dovecot.conf` are file-path references; key material
is not in the repo. Generation N keeps the LDAP bind password in an
out-of-band `passwordFile`, assembled into a mode-600 file under
`/run` at service start — the pattern the replacement should keep.

## 2. Postfix (SMTP)

**Management surface (as configured).**

- Admin CLI set (documented interfaces): `postconf` (config read /
  edit), `postqueue` (queue list/flush), `postsuper` (hold, delete,
  requeue), `postfix check|reload|start|stop`, `postcat` (queue
  file inspection), `postmap` (map rebuild).
- `showq` unix service socket (queue state source for `postqueue`).
- `qmgr`, `pickup`, `cleanup`, `tlsmgr` etc. per the `master.cf`
  service table (D) — the control plane observes queue depth via
  showq, not by scraping the spool.
- Policy-service client of dovecot quota-status (both generations).
- Milter client of rspamd (unix socket N / TCP 11332 D).
- SASL client of dovecot auth (paths per §1 table).
- DMARC/DKIM path: outbound signing delegated to rspamd milter
  (`non_smtpd_milters` set when `cfg.dkimSigning`, N).
- systemd: `postfix.service` requires `dovecot2.service` (and
  `rspamd.service` when DKIM signing, N); `postfix-setup` preStart
  assembles LDAP map files under `/run/postfix/` when LDAP is on.

**Config surface.**

- N: `ghost/postfix.nix` → `services.postfix.*`: generated hash
  maps `valias`, `regex_valias`, `vaccounts`, `regex_vaccounts`,
  `denied_recipients`, `reject_senders`, `reject_recipients`,
  `vhosts` (from `ghost.loginAccounts`, `extraVirtualAliases`,
  `extraSenderLogins`, `forwards`, `domains`); config keys incl.
  `smtpd_banner`, `message_size_limit`, `virtual_transport =
  lmtp:unix:/run/dovecot2/dovecot-lmtp`, DANE
  (`smtp_tls_security_level = dane`, `smtp_dns_support_level =
  dnssec`), TLS protocol/cipher policy, `smtpd_milters`,
  `milter_protocol = 6`, `smtpd_forbid_bare_newline`;
  `submissionOptions`/`submissionsOptions` (SASL-only submission
  with header-cleanup cleanup service stripping `Received`,
  `X-Originating-IP`, `X-Mailer`, `User-Agent`, `X-Enigmail`, and
  optional Message-ID rewrite); masterConfig additions `lmtp`
  (flags=O) and `submission-header-cleanup`.
- D: `etc/postfix/main.cf` (84 lines): `myhostname = qompass.ai`,
  `message_size_limit = 52428800`, MySQL-backed
  `virtual_alias_maps` / `virtual_mailbox_domains` /
  `virtual_mailbox_maps` / `smtpd_sender_login_maps`,
  onion-aware `transport_maps` / `canonical_maps` (Tor relay
  entries), `header_checks = regexp:/etc/postfix/header_checks`,
  strict envelope policy (`strict_rfc821_envelopes`,
  `smtpd_forbid_bare_newline`, `smtpd_forbid_unauth_pipelining`,
  `smtpd_recipient_limit = 5`).
  `etc/postfix/master.cf`: listeners smtp/25, 26, smtps/465
  (wrappermode), 587; internal services per stock table.
  `etc/postfix/header_checks`: 2 reject rules (De-Mail, example.com).
- SQL maps: `etc/postfix/sql/mysql_{tls_policy_in,transport_maps,
  virtual_alias_maps,virtual_auth_maps,virtual_domain_unauth_block,
  virtual_domains_maps,virtual_mailbox_maps}.cf` — each carries
  `user`, `password`, `hosts`, `dbname`, `query` keys against the
  `postfix` DB as user `postfix_readonly`.

**Control plane.** Observe: queue depth and age by queue
(showq/postqueue class), deferral rates, TLS policy outcomes,
listener state, map file freshness (N) / DB reachability (D).
Act (approval-gated): queue flush, hold/release/delete of queued
messages, reload, map rebuild (`postmap` class) — queue deletion
is destructive-hinted and always approval-gated, never
autonomy-eligible in v1 scope (see SPEC §7).

**Secrets flagged.** All seven `etc/postfix/sql/*.cf` files carry a
`password` key; the value at rest in the repo is the literal
placeholder `<redacted>` (pre-scrubbed). No live postfix DB password
was found in the repo.

## 3. Rspamd (filtering, DKIM, DMARC)

**Management surface (as configured).**

- Controller worker: unix socket `/run/rspamd/worker-controller.sock`
  (N, mode 0666) and TCP `*:11334` (D, `override.d/worker-controller.inc`).
  HTTP API of record: `/stat`, `/learnspam`, `/learnham`,
  `/checkv2`, `/ping` (published rspamd controller protocol).
  `rspamc` is wrapped system-wide (N) to default to
  `-h /run/rspamd/worker-controller.sock`.
- `rspamadm` admin CLI: `dkim_keygen` (run as rspamd `ExecStartPre`
  per domain, N), `dmarc_report` (daily systemd timer
  `rspamd-dmarc-reporter`, N), `configtest` class operations.
- Proxy worker (milter): unix `/run/rspamd/rspamd-milter.sock`
  mode 0664 (N) / TCP `*:11332` (D).
- Fuzzy worker: `localhost:11335` (D override), storage backend
  Redis.
- Redis server `rspamd` (`services.redis.servers.rspamd`, N) —
  bayes cache + ratelimit + fuzzy state; `etc/rspamd/local.d/redis.conf`
  points at `127.0.0.1` (D).
- Learn path from dovecot imapsieve (§1) terminates here.

**Config surface.**

- N: `ghost/rspamd.nix` → `services.rspamd.locals`: `milter_headers.conf`
  (`extended_spam_headers = true`), `redis.conf`, `classifier-bayes.conf`
  (redis cache backend), `antivirus.conf` (clamav, action reject),
  `dkim_signing.conf` (path template `$domain.$selector.key`,
  `allow_username_mismatch = true`), `dmarc.conf` (reporting block);
  workers `rspamd_proxy` and `controller` as above; hardened
  `rspamd-dmarc-reporter.service` (full systemd sandbox set) +
  daily timer.
- D: `etc/rspamd/local.d/`: `actions.conf` (reject 15 /
  add_header 8 / greylist 7), `antivirus.conf` (clamav at
  `/var/run/clamav/clamd.ctl`, `max_size = 20971520`),
  `arc.conf` + `dkim_signing.conf` (qompass.ai selectors with key
  paths under `/var/lib/rspamd/dkim/`), `classifier-bayes.conf`
  (`autolearn = true`), `greylist.conf` (`enabled = false`),
  `groups.conf` (CLAM_VIRUS weight 10, AUTHENTICATED_USER score 5),
  `phishing.conf` (phishtank off), `ratelimit.conf` (buckets:
  1/min to, 2/min sending per user, ~500/day sending),
  `statistics_group.conf` (BAYES_SPAM 7.0), `logging.inc`
  (console/systemd, level notice), `options.inc` (DNSSEC on),
  `worker-fuzzy.inc`, `worker-proxy.inc` (`bind_socket = *:11332`);
  `override.d/fuzzy_check.conf` (mumhash rule vs `localhost:11335`);
  `lua/rspamd.local.lua` (AUTHENTICATED_USER symbol callback).

**Control plane.** Observe: controller `/stat` counters, learn
counts, ratelimit state, Redis health, DKIM key presence per
domain, fuzzy worker state. Act (approval-gated): learn spam/ham
(single-message, LearningAdmin class), reload, DKIM key generation
(CertAdmin-adjacent — treat as ConfigChange + approval), DMARC
report dispatch.

**Secrets flagged.** `override.d/worker-controller.inc` carries
`password` and `enable_password` keys; values at rest in the repo
are the literal placeholder `<redacted>`. The controller socket in
generation N is mode 0666 with **no password set in the module
config** — local-socket trust is the only barrier; the census
flags this as a design input for the replacement (SPEC §11).
`worker-fuzzy.inc` `privkey` and `fuzzy_check.conf`
`encryption_key` hold literal template placeholders
(`YOUR_PRIVATE_KEY`, `YOUR_ENCRYPTION_KEY`). The generated
`redis.conf` (N) can embed a `password` line when
`cfg.redis.password` is set; the repo instance shows the
placeholder `<redacted>`.

## 4. ClamAV

**Management surface.** `clamd` daemon socket (N:
`/run/clamav/clamd.sock`; D: `/var/run/clamav/clamd.ctl`) spoken to
by rspamd's antivirus module; `freshclam` updater
(`services.clamav.updater`, N); `clamdscan`/`clamconf` are the
documented operator interfaces. systemd units `clamav-daemon.service`
(required by rspamd when `virusScanning`, N) and the updater unit.

**Config surface.** `ghost/clamav.nix`: `services.clamav.daemon.enable`
+ `settings.PhishingScanURLs = "no"`, updater enable; gated on
`ghost.virusScanning`. D-side settings live only in rspamd's
`antivirus.conf` (symbol `CLAM_VIRUS`, `log_clean = true`,
`scan_mime_parts = false`).

**Control plane.** Observe: daemon ping/version, signature
database age (freshclam state), scan counters via rspamd. Act:
signature update trigger, reload — approval-gated.

**Secrets flagged.** None.

## 5. Prosody (XMPP)

**Management surface (as configured).**

- `prosodyctl` — documented admin CLI (`check config`, user and
  certificate management, `reload`).
- `admin_adhoc` module enabled (administration via XMPP ad-hoc
  commands for `admins = { "map@qompass.ai" }`); `admin_telnet`
  present but commented out (localhost 5582 — disabled).
- HTTP modules: `bosh`, `websocket`, `http_files`, `conversejs`,
  `http_file_share` (component `upload.qompass.ai`, 100 MB size /
  daily quota, 10 GB global), `external_services` (STUN/TURN
  advertisement, ports 3478/5349).
- Authentication is delegated: `authentication = "imap"` against
  `imap_auth_host = "127.0.0.1"` — i.e. **prosody's auth surface is
  dovecot's IMAP**; the dovecot stage therefore changes prosody's
  auth path too (recorded in SPEC §12).
- Components: `conference.qompass.ai` (muc, `muc_mam`),
  `proxy.qompass.ai` (proxy65), `upload.qompass.ai`.
- Storage: `storage = "sql"`, MySQL database `prosody`.
- systemd unit `prosody.service` (Debian-shaped config; no Nix
  module in `ghost/` covers prosody — it exists only in
  generation D).

**Config surface.** `etc/prosody/prosody.cfg.lua` (323 lines):
module list (~45 modules incl. `mam`, `smacks`, `cloud_notify`,
`carbons`, `pep`), `allow_registration = false`,
`c2s_require_encryption = true`, `s2s_require_encryption = true`,
`s2s_secure_auth = false`, archive expiry `1w`, onion alias map
(`qompass.me` and a `.onion` host aliased to `qompass.ai`),
`legacy_ssl_ports = { 5223 }`, `data_path = /var/lib/prosody`,
`Include "conf.d/*.cfg.lua"`.

**Control plane.** Observe: unit state, connected sessions
(adhoc/`prosodyctl` class), MAM/archive growth, component state.
Act (approval-gated): reload, user add/remove (AccountAdmin),
announcement — none in stage-1 adapter scope beyond status
(prosody is a later stage; SPEC §13).

**Secrets flagged.** `sql = { ... password = "YOUR_PASSWORD" }` —
literal placeholder in the repo. `external_services` TURN entries
carry `secret` keys whose repo values are the literal placeholder
`<redacted>`. A commented example line contains the stock upstream
example string `password = "secret"` — documentation text, not a
credential. No live prosody secret was found in the repo.

## 6. Nginx (web edge)

**Management surface.** systemd unit + `nginx -t` / reload
(documented CLI); ACME integration (N): `security.acme` cert for
the FQDN with `reloadServices = [ "postfix.service",
"dovecot2.service" ]` — certificate renewal already fans out to
the mail services, a dependency the control plane must observe.
Generation D vhosts: webmail host (clearnet 443 + onion via unix
socket `unix:/var/run/nginx.sock`), `mta-sts.qompass.ai`
(serves `/.well-known/mta-sts.txt`, mode enforce),
`openpgpkey.qompass.ai` (WKD policy/hu endpoints via PHP).

**Config surface.** N: `ghost/nginx.nix` (nginx only enabled under
the `acme-nginx` certificate scheme). D: `etc/nginx/nginx.conf`,
`etc/nginx/fastcgi.conf`, `etc/nginx/sites-enabled/{mail,mta-sts,
openpgpkey}` — PHP-FPM upstream `unix:/run/php/php8.2-fpm.sock`,
SquirrelMail under `/mail/squirrelmail/`, strict CSP /
Permissions-Policy / COOP-COEP header sets, HSTS preload.

**Control plane.** Observe: unit state, vhost config test result,
cert expiry (shared with §10), ACME renewal state. Act:
config test + reload (ConfigChange, approval-gated).

**Secrets flagged.** None (certificate/key are file paths).

## 7. MariaDB / MySQL (data plane for generation D)

**Management surface.** The database **is** a management surface in
generation D: postfix and dovecot read `mailbox`, `alias`,
`alias_domain`, `domain` tables live (postfixadmin-shaped schema —
account admin happens by SQL row changes); dovecot's dict writes
`mailbox.last_login`. Server administration via the documented
`mysql` client / `mariadb-admin` class interfaces. Prosody owns a
separate `prosody` database on the same server.

**Config surface.** `etc/mysql/mariadb.conf.d/manual_settings.cnf`:
utf8mb4, InnoDB tuning (buffer pool 64M), **at-rest encryption
enforced** — `plugin_load_add = file_key_management`, keyfile under
`/etc/mysql/encryption/`, `innodb_encrypt_tables = FORCE`,
`encrypt_binlog = ON`, `enforce_storage_engine = InnoDB`,
`bind_address = 0.0.0.0`, `max_connections = 200`.

**Control plane.** Observe: server reachability, replication n/a,
table growth for `mailbox`, slow-query state, encryption plugin
loaded. Act: none in stage 1 (account administration is a service
-stage concern; the auth foundation is deferred to the dovecot
stage, SPEC §14).

**Secrets flagged.** DB account passwords live in the *client*
configs (§1, §2), not in the server config. Encryption keyfile
paths are referenced, contents not in the repo.

## 8. Redis (rspamd state)

**Management surface.** `services.redis.servers.rspamd` (N) —
unix-socket server consumed by rspamd bayes/ratelimit/fuzzy;
documented `redis-cli` interface. No dedicated `ghost/` module;
declared inside `ghost/rspamd.nix`.

**Config surface.** `ghost/rspamd.nix` (`services.redis.servers.rspamd.enable`,
group membership for the rspamd service), `etc/rspamd/local.d/redis.conf`
(`servers = "127.0.0.1"`, D).

**Control plane.** Observe: ping, memory, keyspace counts for the
rspamd instance. Act: none in v1 (flush is destructive and out of
scope).

**Secrets flagged.** Optional `password` key in generated
`redis.conf`; repo shows placeholder only (§3).

## 9. kresd (local DNS resolver)

**Management surface.** `services.kresd.enable` only
(`ghost/kresd.nix`, gated on `ghost.localDnsResolver`); host
resolver points at it (`etc/resolv.conf`: `nameserver 127.0.0.1`).
Postfix's DANE posture depends on its DNSSEC validation. The
documented kresd control socket / `cache` CLI class is the admin
interface; the repo configures no management endpoint explicitly.

**Config surface.** `ghost/kresd.nix` (12 lines, enable flag only);
`etc/resolv.conf`.

**Control plane.** Observe: unit state, DNSSEC validation health
(query probe class). Act: cache clear (approval-gated, later
stage).

**Secrets flagged.** None.

## 10. Certificates, systemd platform, monit, backup

**Certificates.** `ghost/common.nix` resolves the certificate
scheme (`manual` / `selfsigned` / `acme` / `acme-nginx`) to
`certificatePath`/`keyPath` consumed by dovecot, postfix, nginx.
`ghost/systemd.nix` defines `ghost-selfsigned-certificate.service`
(openssl oneshot) and the dependency web: dovecot2 and postfix
`wants`/`after` the certificate deps; postfix `requires`
dovecot2.service. ACME reload fan-out per §6. **The control plane
must observe cert expiry and renewal state for every scheme** —
this is a first-class observe surface, not an afterthought.

**systemd platform.** Units/timers of record: `dovecot2.service`,
`postfix.service`, `postfix-setup.service`,
`activate-virtual-mail-users.service` (writes per-user sieve
scripts before dovecot starts), `rspamd.service`,
`rspamd-dmarc-reporter.{service,timer}` (daily),
`clamav-daemon.service`, `redis-rspamd.service`,
`ghost-selfsigned-certificate.service`, `mail-cron.{service,timer}`
(D: PHP cron every 5 min for the webmail stack), plus stock
prosody/nginx/mariadb units in generation D. `systemctl` /
`journalctl` are the management interfaces; the control plane's
Host adapter is built on them.

**Monit.** `ghost/monit.nix`: `services.monit` with
`set alert <cfg.monitoring.alertAddress>` + free-form
`cfg.monitoring.config`, gated on `ghost.monitoring.enable`. The
control plane should treat monit as a peer observer (alert
address is an observe target), not a subordinate.

**Backup.** `ghost/borgbackup.nix` (borg jobs, passphrase from
`passphraseFile`) and `ghost/rsnapshot.nix`
(`services.rsnapshot`, pre/postexec hooks) — present in the module
set; out of control-plane scope for stage 1, listed so later
stages do not rediscover them.

**Firewall.** `ghost/networking.nix` opens exactly the mail port
set (§0) plus 8080 under `acme-nginx`. Generation D additionally
relies on `etc/rc.local` iptables rules forcing egress through
Tor (transproxy 9040) with DNS redirect to the local resolver —
an egress posture the control plane's own traffic must respect
(it is one reason the daemon binds only to the PQ VPN, SPEC §9).

**Secrets flagged.** Borg passphrase is referenced by file path
only. No values in repo.

## 11. Cross-service dependency web (what the control plane must model)

1. postfix → dovecot: SASL auth socket, LMTP delivery socket,
   quota-status policy service. Postfix is *downstream* of
   dovecot for auth and delivery.
2. prosody → dovecot: IMAP authentication.
3. dovecot → rspamd: imapsieve learn pipe → controller socket.
4. postfix → rspamd: milter (both directions of mail flow).
5. rspamd → clamav, rspamd → redis, rspamd → MariaDB (D:
   no — rspamd state is Redis; MariaDB serves postfix/dovecot/
   prosody).
6. postfix/dovecot/prosody → MariaDB (generation D only).
7. ACME → postfix + dovecot reloads; certificate scheme → all
   TLS listeners.
8. kresd → postfix DANE validation.
9. systemd ordering: certificates → dovecot2 → postfix;
   redis + clamav → rspamd → postfix.

## 12. Census headline counts and secret findings

- Services censused: **10** (dovecot, postfix, rspamd, clamav,
  prosody, nginx, mariadb, redis, kresd, monit) plus the systemd /
  certificate / backup platform layer.
- Config files read: **58** (40 under `etc/`, 15 Nix modules,
  `default.nix`, 2 sieve scripts); option surface of record:
  **117** `ghost.*` options.
- Management interfaces enumerated: **31** — doveadm class, auth
  socket, quota-status (unix + inet), dict proxy, ManageSieve,
  LMTP (×2 generations), imapsieve learn pipe, postconf,
  postqueue, postsuper, postcat, postmap, showq socket, rspamd
  controller (unix + TCP), rspamc, rspamadm, rspamd milter proxy,
  fuzzy worker, clamd socket, freshclam, prosodyctl, prosody
  admin_adhoc, prosody HTTP endpoints, nginx CLI/systemd, mysql
  admin class, the generation-D SQL schema itself, redis-cli
  class, kresd control class, systemctl/journalctl, monit.
- Secret findings: **2 live secret values present in the repo**
  (both dovecot SQL `connect` strings, §1 — values redacted before
  transfer and never quoted); **9 further secret-bearing keys**
  hold placeholders or file-path references only (§2, §3, §5,
  §7, §8, §10). Recommendation carried into SPEC §14: the two
  live values should be rotated and moved to the passwordFile
  pattern generation N already uses for LDAP — an Owner act,
  outside this lane.
