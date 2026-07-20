{ pkgs ? import <nixpkgs> {} }:

let
  libPath = with pkgs; lib.makeLibraryPath [
    libGL
    libxkbcommon
    wayland
    vulkan-loader
  ];
in
pkgs.mkShell {
  buildInputs = with pkgs; [
    pkg-config
    libxkbcommon
    wayland
    vulkan-headers
    vulkan-loader
    dbus
  ];

  LD_LIBRARY_PATH = libPath;
}
