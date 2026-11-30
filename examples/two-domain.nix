# /qompassai/ghost/examples/two-domain.nix
# Ghost Two-Domain Example — qompass.ai + ntranch.io on one host
# Copyright (C) 2026 Qompass AI, All rights reserved
####################################################
#
# The D-1081 (2026-11-08) deployment shape: ONE Ghost host serves
# both lanes' mail. This file composes the two single-domain
# deployment intents (examples/qompass-ai.nix and
# examples/ntranch-io.nix) and adds only the host-level decisions
# a merged host forces:
#
#   - One fqdn. The host's mail name is mail.qompass.ai (the
#     packet's host of record); mail.ntranch.io is carried as a
#     certificate domain so ranch clients get a valid TLS name on
#     the same host.
#   - One global DKIM selector ("ghost", qompass.ai's of record)
#     plus the per-domain override that gives ntranch.io its own
#     selector ("ntranch", route spec SS10): each domain is signed
#     with its own key under its own selector, so each publishes
#     its own selector._domainkey record.
#   - The credential file paths stay exactly as the single-domain
#     files name them; the merged host's sops file simply carries
#     all four.
#
# Everything else — mailboxes, aliases, send-as rights, the two
# automation logins' scoping, catch-all OFF on both domains — is
# inherited unchanged from the two imported files, and
# tests/two-domain.nix proves the union behaves as two isolated
# lanes on one host.
#
# The relay (D-1081 send path) is a host concern, not a policy
# concern: it stays OFF here and is enabled by the NAS host
# configuration (with the OCI endpoint and the sops-rendered SASL
# map), never by editing policy.
{ lib, ... }:
{
  imports = [
    ./qompass-ai.nix
    ./ntranch-io.nix
  ];

  ghost = {
    # Both imported files set fqdn; the merged host decides once.
    fqdn = lib.mkForce "mail.qompass.ai";
    certificateDomains = [ "mail.ntranch.io" ];

    # Both imported files set the global selector (qompass.ai:
    # "ghost"; ntranch.io: "ntranch"). The merged host pins the
    # global to qompass.ai's of record and expresses the ranch's
    # selector as the per-domain override.
    dkimSelector = lib.mkForce "ghost";
    dkimSelectors = {
      "ntranch.io" = "ntranch";
    };
  };
}
