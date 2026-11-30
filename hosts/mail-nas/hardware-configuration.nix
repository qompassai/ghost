# /qompassai/ghost/hosts/mail-nas/hardware-configuration.nix
# Ghost mail host (NAS VM) — PLACEHOLDER hardware configuration
# Copyright (C) 2026 Qompass AI, All rights reserved
####################################################
#
# PLACEHOLDER — this file exists only so the staged NAS host
# definition evaluates end to end before the VM exists. At
# provisioning (Stage 1) it is REPLACED by the output of
# `nixos-generate-config` inside the Synology VMM guest, adjusted
# to the two-disk layout below. Nothing here describes a real
# disk yet.
#
# Intended layout (route spec SS2): a 64 GiB system disk plus a
# separate mail-store disk mounted at /var/vmail (the Ghost
# module's mailDirectory), sized at 4x the measured Proton
# mailbox, minimum 100 GiB, thin-provisioned, so the store can be
# snapshotted and backed up independently of the system disk.
{ ... }:
{
  boot.initrd.availableKernelModules = [
    "virtio_pci"
    "virtio_blk"
    "virtio_net"
    "xhci_pci"
    "sr_mod"
  ];
  boot.loader.systemd-boot.enable = true;
  boot.loader.efi.canTouchEfiVariables = true;

  fileSystems."/" = {
    device = "/dev/disk/by-label/nixos-placeholder";
    fsType = "ext4";
  };

  # Mail store: separate virtual disk (see header). The label is
  # assigned when the VM is provisioned.
  fileSystems."/var/vmail" = {
    device = "/dev/disk/by-label/ghost-mail-placeholder";
    fsType = "ext4";
  };
}
