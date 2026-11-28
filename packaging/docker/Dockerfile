# Image de compilation Linux (Arch, comme la CI et le PKGBUILD).
FROM archlinux:latest

RUN pacman -Syu --noconfirm --needed base-devel rust git \
    && pacman -Scc --noconfirm

WORKDIR /src
