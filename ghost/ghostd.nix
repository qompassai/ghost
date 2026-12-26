# /qompassai/ghost/ghost/ghostd.nix
# Qompass AI Ghost — Rust control plane (ghostd)
#
# The NixOS module for the Ghost Rust stack's control-plane
# daemon (rust/crates/ghostd). It declares the daemon; it
# does not deploy it anywhere by itself — enabling it is an
# Owner act per programme stage, and the network bind waits
# on the post-quantum VPN interface facts (SPEC.md OD-1):
# while `vpnBindAddress` is null the daemon serves its
# local channels only and `--serve-net` refuses.
{ options, config, lib, pkgs, ... }:
let
  cfg = config.ghost.ghostd;
  # Dovecot unit name is pin-dependent; see ghost/dovecot.nix.
  dovecotUnitName =
    if options.services.dovecot2 ? "hasNewUnitName"
    then "dovecot"
    else "dovecot2";
in
{
  options.ghost.ghostd = {
    enable = lib.mkEnableOption "Ghost Rust control plane (ghostd)";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.rustPlatform.buildRustPackage {
        pname = "ghostd";
        version = "0.1.0";
        src = ../rust;
        cargoLock.lockFile = ../rust/Cargo.lock;
      };
      description = ''
        The ghostd package: the daemon and ghostctl, built
        from this repo's rust/ workspace.
      '';
    };

    vpnBindAddress = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "ghost0";
      description = ''
        Interface/address of the post-quantum VPN the
        daemon's network faces bind to (SPEC.md OD-1). Null
        (the default) keeps the daemon on its local channels:
        no network listener is configured, and the daemon
        refuses `--serve-net` with the OD-1 reason. The
        option exists so the bind lands as configuration the
        day the VPN interface facts do — never as a guess in
        the daemon.
      '';
    };

    auditLogPath = lib.mkOption {
      type = lib.types.path;
      default = "/var/lib/ghostd/audit.jsonl";
      description = ''
        The hash-chained audit log (SPEC.md §8). The daemon
        verifies the chain on open and refuses to start over
        a log it cannot verify.
      '';
    };

    autonomySwitchPath = lib.mkOption {
      type = lib.types.path;
      default = "/etc/ghostd/autonomy.json";
      description = ''
        The Owner-only autonomy switch file (SPEC.md §7).
        Root-owned, mode 0600, written only by ghostctl on
        the host; the daemon reads it fresh for every action
        and treats an unverifiable file as a refusal.
      '';
    };

    approvalDir = lib.mkOption {
      type = lib.types.path;
      default = "/var/lib/ghostd/approvals";
      description = ''
        The approval drop directory (SPEC.md §6): digest-
        named artefacts written by ghostctl, consumed
        single-use by the daemon.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    users.users.ghostd = {
      isSystemUser = true;
      group = "ghostd";
      description = "Ghost Rust control plane";
    };
    users.groups.ghostd = { };

    systemd.services.ghostd = {
      description = "Ghost Rust control plane (ghostd)";
      wantedBy = [ "multi-user.target" ];
      after = [
        "network-online.target"
        "${dovecotUnitName}.service"
        "postfix.service"
        "rspamd.service"
      ];
      serviceConfig = {
        ExecStart = lib.concatStringsSep " " [
          "${cfg.package}/bin/ghostd"
          "--audit-log ${cfg.auditLogPath}"
          "--switch-file ${cfg.autonomySwitchPath}"
          "--approval-dir ${cfg.approvalDir}"
        ];
        User = "ghostd";
        Group = "ghostd";
        StateDirectory = "ghostd";
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ReadWritePaths = [ "/var/lib/ghostd" ];
        ReadOnlyPaths = [ cfg.autonomySwitchPath ];
      };
    };
  };
}
