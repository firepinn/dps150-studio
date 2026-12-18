# The package image: the build image plus what turns the program into the
# downloads. ./dev --image package builds the build image first and passes its
# tag in as BASE; the tag of this image hashes both files.
#
# Pinned versions (bump deliberately, each in its own commit):
#   cargo-zigbuild  0.24.1     zig 0.16.0 (the linker behind the Windows
#                              cross-build, so one image makes both downloads)
#   zipsign         0.3.0      (signs the release archives for the updater)
#   zip             distro     (zips the Windows download)
ARG BASE
FROM ${BASE}

RUN apt-get update \
 && apt-get install -y --no-install-recommends zip file \
 && rm -rf /var/lib/apt/lists/*

# appimagetool is itself an AppImage; without FUSE in the image it needs the
# extract-and-run escape hatch.
ENV APPIMAGE_EXTRACT_AND_RUN=1

# appimagetool, pinned by its sha256 (the continuous release).
RUN curl -fsSL -o /usr/local/bin/appimagetool \
      https://github.com/AppImage/AppImageKit/releases/download/continuous/appimagetool-x86_64.AppImage \
 && echo 'b90f4a8b18967545fda78a445b27680a1642f1ef9488ced28b65398f2be7add2  /usr/local/bin/appimagetool' | sha256sum -c - \
 && chmod +x /usr/local/bin/appimagetool

# zig, the linker behind cargo-zigbuild, pinned with its checksum.
RUN curl -fsSL -o /tmp/zig.tar.xz \
      https://ziglang.org/download/0.16.0/zig-x86_64-linux-0.16.0.tar.xz \
 && echo '70e49664a74374b48b51e6f3fdfbf437f6395d42509050588bd49abe52ba3d00  /tmp/zig.tar.xz' | sha256sum -c - \
 && mkdir -p /opt && tar -xJf /tmp/zig.tar.xz -C /opt \
 && ln -s /opt/zig-x86_64-linux-0.16.0/zig /usr/local/bin/zig \
 && rm /tmp/zig.tar.xz

RUN cargo install --locked --version 0.24.1 cargo-zigbuild \
 && cargo install --locked --version 0.3.0 zipsign