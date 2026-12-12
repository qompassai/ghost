# /qompassai/ghost/ghost/ghostcal.nix
# Ghost calendar service (ghostcal)
#
# The NixOS module for the Ghost Rust stack's calendar
# daemon (rust/crates/ghostcal): a bespoke CalDAV service
# (RFC 4791) over a clean-room iCalendar core (RFC 5545),
# storing one .ics file per object in a per-user vdir.
#
# The module declares the daemon; it does not deploy it
# anywhere by itself — enabling it is an Owner act. Two
# properties are enforced in the daemon itself, not just
# here: the bind address must be private (loopback,
# RFC 1918, ULA, link-local — a public bind is refused at
# startup), and credentials verify against the host's own
# loginAccounts credential base: the passwd file below is
# generated from `ghost.loginAccounts` by the same
# mechanism (and the same common.nix passwordFiles) that
# generates dovecot's /run/dovecot2/passwd.
{ config, lib, pkgs, ... }:
with (import ./common.nix { inherit config pkgs lib; });
let
  cfg = config.ghost.ghostcal;
  ghostCfg = config.ghost;
  passwdDir = "/run/ghostcal";
  passwdFile = "${passwdDir}/passwd";
  genPasswdScript = pkgs.writeScript "generate-ghostcal-passwd-file" ''
    #!${pkgs.stdenv.shell}
    set -euo pipefail
    if (! test -d "${passwdDir}"); then
      mkdir "${passwdDir}"
      chmod 755 "${passwdDir}"
    fi
    # Prevent world-readable password files, even temporarily.
    umask 077
    for f in ${
      builtins.toString
      (lib.mapAttrsToList (name: _: passwordFiles."${name}") ghostCfg.loginAccounts)
    }; do
      if [ ! -f "$f" ]; then
        echo "Expected password hash file $f does not exist!"
        exit 1
      fi
    done
    cat <<EOF > ${passwdFile}
    ${lib.concatStringsSep "\n" (lib.mapAttrsToList
      (name: _: "${name}:${"$(head -n 1 ${passwordFiles."${name}"})"}::::::")
      ghostCfg.loginAccounts)}
    EOF
  '';
in
{
  options.ghost.ghostcal = {
    enable = lib.mkEnableOption "Ghost calendar service (ghostcal)";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.rustPlatform.buildRustPackage {
        pname = "ghostcal";
        version = "0.1.0";
        src = ../rust;
        cargoLock.lockFile = ../rust/Cargo.lock;
      };
      description = ''
        The ghostcal package, built from this repo's rust/
        workspace.
      '';
    };

    bindAddress = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "10.77.0.2";
      description = ''
        The address ghostcal binds. There is no default and
        enabling the service without one is an assertion
        failure: the calendar holds personal data and its
        interface is chosen by the host's configuration,
        never guessed. The daemon itself refuses any
        non-private address (loopback, RFC 1918, IPv6 ULA,
        link-local) at startup, whatever is configured
        here — the private-interface rule is the daemon's,
        this option is where the chosen interface lands.
      '';
    };

    port = lib.mkOption {
      type = lib.types.port;
      default = 5232;
      description = ''
        The TCP port ghostcal serves on `bindAddress`
        (5232 is the conventional CalDAV port).
      '';
    };

    dataDir = lib.mkOption {
      type = lib.types.path;
      default = "/var/lib/ghostcal";
      description = ''
        The vdir root: one directory per user, one per
        calendar, one .ics file per object — the same tree
        khal/vdirsyncer-class tools read, and the tree
        `ghostcal --verify-vdir` re-reads for interop
        checks.
      '';
    };

    auditLogPath = lib.mkOption {
      type = lib.types.path;
      default = "/var/lib/ghostcal/audit.jsonl";
      description = ''
        The hash-chained audit log (ghost-audit, SPEC §8).
        The daemon verifies the chain on open and refuses
        to start over a log it cannot verify.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.bindAddress != null;
        message = "ghost.ghostcal.bindAddress must be set (a private interface address) to enable ghostcal";
      }
      {
        assertion = !(config.services.radicale.enable or false);
        message = "ghostcal and radicale are both CalDAV services; enable only one";
      }
    ];

    users.users.ghostcal = {
      isSystemUser = true;
      group = "ghostcal";
      description = "Ghost calendar service";
    };
    users.groups.ghostcal = { };

    systemd.services.ghostcal = {
      description = "Ghost calendar service (ghostcal)";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      serviceConfig = {
        ExecStartPre = genPasswdScript;
        ExecStart = lib.concatStringsSep " " [
          "${cfg.package}/bin/ghostcal"
          "--bind ${cfg.bindAddress}"
          "--port ${toString cfg.port}"
          "--data-dir ${cfg.dataDir}"
          "--passwd-file ${passwdFile}"
          "--audit-log ${cfg.auditLogPath}"
        ];
        User = "ghostcal";
        Group = "ghostcal";
        StateDirectory = "ghostcal";
        RuntimeDirectory = "ghostcal";
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ReadWritePaths = [ cfg.dataDir ];
      };
    };
  };
}
