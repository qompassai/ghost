# /qompassai/ghost/ghost/nginx.nix
# Qompass AI Ghost Nginx
# Copyright (C) 2025 Qompass AI, All rights reserved
####################################################
{ options, config, pkgs, lib, ... }:
with (import ./common.nix { inherit config lib pkgs; });
let
  cfg = config.ghost;
  # Dovecot unit name is pin-dependent; see ghost/dovecot.nix.
  dovecotUnitName =
    if options.services.dovecot2 ? "hasNewUnitName"
    then "dovecot"
    else "dovecot2";
in
{
  config = lib.mkIf (cfg.enable && (cfg.certificateScheme == "acme" || cfg.certificateScheme == "acme-nginx")) {
    services.nginx = lib.mkIf (cfg.certificateScheme == "acme-nginx") {
      enable = true;
      virtualHosts."${cfg.fqdn}" = {
        serverName = cfg.fqdn;
        serverAliases = cfg.certificateDomains;
        forceSSL = true;
        enableACME = true;
      };
    };
    security.acme.certs."${cfg.acmeCertificateName}".reloadServices = [
      "postfix.service"
      "${dovecotUnitName}.service"
    ];
  };
}
