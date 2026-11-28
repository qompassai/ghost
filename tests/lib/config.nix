# /qompassai/ghost/tests/lib/config.nix
# Qompass AI Ghost Test Lib Config
# Copyright (C) 2025 Qompass AI, All rights reserved
####################################################
{
  lib,
  ...
}:
{
  # No stateVersion line: the upstream mailserver.stateVersion option has
  # no counterpart in this fork (the module declares only ghost.* options,
  # none of them a stateVersion). Setting it here made every NixOS test
  # fail evaluation on an undeclared option.
  virtualisation.cores = lib.mkDefault 2;
  services.rspamd.locals."options.inc".text = ''
    dns {
       nameservers = ["127.0.0.1", "::1"];
      # nameservers = ["127.0.0.1", "::1", "127.0.0.1:9053", "[::1]:9053"];
      timeout = 0.0s;
      retransmits = 0;
    }
  '';
}
