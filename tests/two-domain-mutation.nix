# /qompassai/ghost/tests/two-domain-mutation.nix
# Ghost Test — MUTATION CONTROL for tests/two-domain.nix
# Copyright (C) 2026 Qompass AI, All rights reserved
####################################################
#
# Planted-mutation control. This test takes the two-domain test's
# machine and adds ONE policy mutation: a cross-domain sender
# grant (the qompass.ai human login may submit as
# matt@ntranch.io) that two-domain.nix's isolation assertions
# expect Postfix to REFUSE. Here the identical probe must be
# ACCEPTED. If the mutation run did not flip the outcome, the
# isolation assertions in two-domain.nix would be vacuous (they
# would also "pass" with submission broken entirely) — so this
# control passing is part of the two-domain gate, not an extra.
#
# Everything else about the machine is the two-domain machine,
# imported unchanged.
{ pkgs, lib, ... }:
let
  base = import ./two-domain.nix { inherit pkgs lib; };
  ntranchPasswordFile = pkgs.writeText "ntranch-password" "ntranch-password";
  qompassPasswordFile = pkgs.writeText "qompass-password" "qompass-password";
in
{
  name = "two-domain-mutation";
  nodes = {
    machine =
      { ... }:
      {
        imports = [ base.nodes.machine ];
        ghost.extraSenderLogins = {
          # THE MUTATION: the ranch automation grant, plus a
          # cross-domain send-as grant to the qompass human login.
          # (mkForce: the imported example already defines this key
          # with the automation grant alone.)
          "matt@ntranch.io" = lib.mkForce [
            "automation@ntranch.io"
            "map@qompass.ai"
          ];
        };
      };
  };
  testScript = ''
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_open_port(25)
    machine.wait_for_open_port(587)
    machine.wait_for_open_port(1993)

    # Control sanity: in-domain submission still works as the
    # human login's own identity. Retried like two-domain.nix's
    # first probe: the rspamd milter tempfails (451) while it
    # loads. (A duplicate sanity delivery is harmless.)
    machine.wait_until_succeeds(
        "smtp-probe --port 587 --starttls --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --from map@qompass.ai "
        "--to map@qompass.ai --subject mutation-sanity")

    # THE CONTROL: with the cross-domain grant planted, the probe
    # two-domain.nix expects to fail is ACCEPTED, and the message
    # is delivered to the ranch mailbox.
    machine.succeed(
        "smtp-probe --port 587 --starttls --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --from matt@ntranch.io "
        "--to matt@ntranch.io --subject xdomain-1")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --subject xdomain-1")
  '';
}
