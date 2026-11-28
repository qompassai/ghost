# /qompassai/ghost/ghost/mcp.nix
# Qompass AI Ghost MCP
# Copyright (C) 2025 Qompass AI, All rights reserved
####################################################
{ config, lib, pkgs, ... }:
with lib;
let
  cfg = config.ghost;
  mcp = cfg.mcp;
  # The account table, re-shaped into the export the MCP server reads:
  # names and aliases only — password hashes never leave the mail config.
  ghostConfig = pkgs.writeText "ghost-mcp-ghost-config.json" (builtins.toJSON {
    vaccounts = mapAttrsToList
      (key: account: {
        address = account.name;
        display_name = "";
      })
      cfg.loginAccounts;
    valias = flatten (mapAttrsToList
      (key: account:
        map
          (alias: {
            inherit alias;
            targets = [ account.name ];
          })
          account.aliases)
      cfg.loginAccounts);
  });
in
{
  options.ghost.mcp = {
    enable = mkEnableOption "the Ghost MCP server (anti-data-broker tooling)";

    package = mkOption {
      type = types.package;
      default = pkgs.rustPlatform.buildRustPackage {
        pname = "ghost-mcp";
        version = "0.1.0";
        src = lib.cleanSourceWith {
          src = ../mcp;
          filter = path: _type: baseNameOf path != "target";
        };
        cargoLock.lockFile = ../mcp/Cargo.lock;
        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = [ pkgs.openssl ];
      };
      description = "The ghost-mcp package to run.";
    };

    mailbox = mkOption {
      type = types.str;
      example = "brokers@example.com";
      description = ''
        The campaign mailbox identity: a key of
        {option}`ghost.loginAccounts`. The MCP server sends as this
        identity only. Ghost's sender-login map (the vaccounts file) is
        what binds the account's login to this one send-as identity; the
        matching scoped credential is provisioned through the environment
        file, never through the Nix store.
      '';
    };

    environmentFile = mkOption {
      type = types.str;
      default = "/var/lib/ghost-mcp/ghost-mcp.env";
      example = "/var/lib/ghost-mcp/ghost-mcp.env";
      description = ''
        Environment file holding the mailbox credential
        (`GHOST_MCP_SMTP_PASS`), provisioned at deploy time from `pass`
        on the deployment host, for example by rendering
        `pass show ghost-mcp/smtp` into this path with mode 0600.
        The file lives outside the Nix store on purpose: the store is
        world-readable, so the configuration names the credential's
        source and path only, never its value. The unit tolerates the
        file being absent; the server then reports sends as
        secret-unavailable instead of failing.
      '';
    };
  };

  config = mkIf mcp.enable {
    assertions = [
      {
        assertion = cfg.enable;
        message = "ghost.mcp requires ghost itself to be enabled.";
      }
      {
        assertion = cfg.loginAccounts ? ${mcp.mailbox};
        message = "ghost.mcp.mailbox must name an account in ghost.loginAccounts.";
      }
    ];

    environment.systemPackages = [ mcp.package ];

    systemd.sockets.ghost-mcp = {
      description = "Ghost MCP server socket";
      wantedBy = [ "sockets.target" ];
      socketConfig = {
        Accept = true;
        ListenStream = "/run/ghost-mcp/ghost-mcp.sock";
        SocketMode = "0660";
        DirectoryMode = "0750";
      };
    };

    systemd.services."ghost-mcp@" = {
      description = "Ghost MCP server (anti-data-broker tooling)";
      # The hardening posture mirrors ghost's own units (see the rspamd
      # reporter in ghost/rspamd.nix), with one deliberate difference: no
      # IPAddressAllow=localhost, because the server must reach the
      # public data-broker registries as well as the local submission
      # and IMAP services.
      serviceConfig = {
        Type = "simple";
        ExecStart = "${mcp.package}/bin/ghost-mcp";
        DynamicUser = true;
        StateDirectory = "ghost-mcp";
        StateDirectoryMode = "0700";
        UMask = "0077";
        EnvironmentFile = "-${mcp.environmentFile}";
        StandardInput = "socket";
        StandardOutput = "socket";
        StandardError = "journal";
        AmbientCapabilities = [ ];
        CapabilityBoundingSet = "";
        DevicePolicy = "closed";
        LockPersonality = true;
        NoNewPrivileges = true;
        PrivateDevices = true;
        PrivateMounts = true;
        PrivateTmp = true;
        PrivateUsers = true;
        ProtectClock = true;
        ProtectControlGroups = true;
        ProtectHome = true;
        ProtectHostname = true;
        ProtectKernelLogs = true;
        ProtectKernelModules = true;
        ProtectKernelTunables = true;
        ProtectProc = "invisible";
        ProcSubset = "pid";
        ProtectSystem = "strict";
        RemoveIPC = true;
        RestrictAddressFamilies = [ "AF_UNIX" "AF_INET" "AF_INET6" ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [ "@system-service" "~@privileged" ];
      };
      environment = {
        GHOST_MCP_HOME = "/var/lib/ghost-mcp";
        GHOST_MCP_GHOST_CONFIG = "${ghostConfig}";
        GHOST_MCP_SMTP_HOST = "localhost";
        GHOST_MCP_SMTP_PORT = "587";
        GHOST_MCP_SMTP_USER = mcp.mailbox;
        GHOST_MCP_IMAP_HOST = "localhost";
      };
    };
  };
}
