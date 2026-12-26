# /qompassai/ghost/hosts/mail-nas/configuration.nix
# Ghost mail host — NixOS VM on the Owner's Synology NAS (D-1081)
# Copyright (C) 2026 Qompass AI, All rights reserved
####################################################
#
# STAGED — NOT DEPLOYED. Authored 2026-11-29 in the two-domain
# build-out. This is the D-1081 host: a NixOS VM under Synology
# Virtual Machine Manager, serving BOTH qompass.ai and ntranch.io
# (policy composed by examples/two-domain.nix from the two
# single-domain intents), receiving/storing at home and sending
# only via the OCI Email Delivery relay on 587.
#
# It supersedes the role of hosts/mail/configuration.nix (the
# Stage 0 skeleton for the struck OCI-instance route); that file
# stays on its branch as the record of the earlier route.
#
# Design of record: goals/ghost-full-self-host-mail-for-qompass-ai/
# files/nas-relay-route-spec.md (the packet's stages, the cage in
# SS4, and the relay in SS5 all live there). Deployment is gated on
# the Stage 0/1 facts in that spec's SS9 — NAS model/RAM, TDS
# inbound-25 / CGNAT / static-IP, the OCI endpoint + SPF include
# verified against OCI docs, and the Proton mailbox size. Nothing
# here has been deployed, and no DNS points at it.
#
# This file contains ONLY host-level concerns: identity, operator
# access, secrets plumbing, and the relay endpoint. Mail policy
# lives in examples/two-domain.nix; do not restate it here.
{ config, lib, pkgs, ghostdPackage, ... }:
{
  imports = [ ./hardware-configuration.nix ];

  # Host identity. The Ghost module's fqdn (mail.qompass.ai) is set
  # by examples/two-domain.nix and governs mail behaviour; this is
  # the OS-level hostname.
  networking.hostName = "mail";
  networking.domain = "qompass.ai";

  # The cage (route spec SS4) is enforced at the network layers —
  # dedicated mail VLAN on the managed switch, the VM bridged only
  # to that VLAN, the router forwarding exactly 25 / 465 / 587 /
  # 993(->1993) / 80 / 443 to the VM, DSM never forwarded. The
  # host-side posture that belongs in this file: no services beyond
  # Ghost's own (the module opens the mail ports itself;
  # ghost.openFirewall defaults to true) and key-only SSH,
  # reachable from the LAN/tailnet side of the cage only.
  services.openssh = {
    enable = true;
    settings = {
      PasswordAuthentication = false;
      PermitRootLogin = "prohibit-password";
    };
  };
  # TODO(stage1): operator public key, added at provisioning. No
  # key material is ever committed to this repo.
  users.users.root.openssh.authorizedKeys.keys = [ ];

  # ACME terms + contact. The production policy selects the
  # module's acme-nginx certificate scheme (mail.qompass.ai, with
  # mail.ntranch.io as a certificate domain), and NixOS requires
  # the host to accept the CA's terms and name a contact.
  # postmaster@ is an alias of the operator mailbox on each domain.
  security.acme = {
    acceptTerms = true;
    defaults.email = "postmaster@qompass.ai";
  };

  # The estate control plane for this host (ghost grill cure
  # C-03, 2026-12-23): ghostd runs ON the host it operates --
  # its backend is host-local (systemctl + /etc), so the primo
  # instance cannot operate this VM. Local channels only:
  # vpnBindAddress stays null, so --serve-net refuses until the
  # OD-1 VPN facts land as their own decision.
  # C-03 UN-HELD (Stage 1, 2026-12-25): the G-07 interlock is
  # cured by the scoped compiler overlay in flake.nix -- the
  # host stays on the 25.05 pin and ghostd is built with the
  # locked unstable input's rustc/cargo 1.88.0 through a
  # 25.05-made rustPlatform (see the ghostdPackage specialArg
  # there).
  ghost.ghostd = {
    enable = true;
    package = ghostdPackage;
  };

  # G-10 (grill finding, 2026-12-23; applied Stage 1,
  # 2026-12-25): no STARTTLS-IMAP listener on this host. The
  # router matrix forwards 993 only; with enableImap at its
  # default (true) the module would also listen on 1143 and
  # open it in the host firewall -- an exposure the spec
  # never asked for. IMAP on this host is TLS-only.
  ghost.enableImap = false;

  # The D-1081 send path: all non-local outbound mail relays via
  # OCI Email Delivery on 587; Ghost DKIM-signs before the relay
  # (per-domain selectors: ghost / ntranch), so DMARC aligns.
  # The endpoint string is the documented OCI SMTP hostname for
  # the tenancy's home region (Phoenix) — VERIFY against OCI's
  # Email Delivery documentation at Stage 1 and pin the verified
  # string here before deploying (route spec SS9 item 5); do not
  # deploy on an unverified endpoint.
  ghost.relay = {
    enable = true;
    host = "smtp.email.us-phoenix-1.oci.oraclecloud.com"; # TO-VERIFY (Stage 1, OCI docs)
    port = 587;
    # The OCI SMTP credential's username (an IAM user OCID),
    # recorded when the credential is created (Stage 0, Owner's
    # console). The credential pair itself reaches the host only
    # as the sops-rendered SASL map below.
    username = null; # TODO(stage0): OCI SMTP credential username
    passwordMapFile = "/run/secrets/ghost-relay-sasl-map";
  };

  # Secrets plumbing. The policy files read five hashed-password /
  # credential files from /run/secrets/; sops-nix renders them
  # there from the operator's encrypted secrets file, created ON
  # the VM at provisioning and never committed.
  sops.defaultSopsFile = "/var/lib/ghost/secrets.yaml";
  # The secrets file does not exist yet, so sops-nix's eval-time
  # validation cannot pass in the staged host. Disabled here and
  # ONLY here: at provisioning, once the real file is in place,
  # this line comes out and validation returns to its default.
  sops.validateSopsFiles = false;
  sops.secrets = {
    "ghost-map-passwordhash" = { };
    "ghost-automation-passwordhash" = { };
    "ghost-matt-passwordhash" = { };
    "ghost-automation-ntranch-passwordhash" = { };
    # One Postfix SASL map line for the relay:
    # "[smtp.email.<region>.oci.oraclecloud.com]:587 user:password"
    # with the verified endpoint string substituted.
    "ghost-relay-sasl-map" = { };
  };

  # Brute-force mitigation (ghost grill cure C-05, 2026-12-23):
  # the stack as staged ships no lockout of any kind -- the only
  # brake on credential guessing is Dovecot's built-in failure
  # delay. fail2ban jails cover the two internet-facing auth
  # surfaces (submission SASL via postfix, IMAP via dovecot).
  services.fail2ban = {
    enable = true;
    jails = {
      postfix.settings = {
        enabled = true;
        filter = "postfix[mode=auth]";
        maxretry = 5;
        findtime = "10m";
        bantime = "1h";
      };
      dovecot.settings = {
        enabled = true;
        filter = "dovecot";
        maxretry = 5;
        findtime = "10m";
        bantime = "1h";
      };
    };
  };

  # Mail hosts keep their own clock honest: DKIM/DMARC evaluation
  # and queue retries all assume sane time.
  time.timeZone = "UTC";

  # Pinned release line for the deployment (cutover packet, Stage
  # 1: deploy from the pinned 25.05 line, whose VM-test evidence
  # the plan stands on. The tree also evaluates on the unstable
  # pin since the G-04 cure (2026-12-25); this host stays on
  # 25.05 by the plan's sequencing, not by an eval constraint.)
  system.stateVersion = "25.05";
}
