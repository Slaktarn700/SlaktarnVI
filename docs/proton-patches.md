# The two Proton patches

The tested PC runs a **copy** of Proton Experimental (`experimental-11.0-20261112`) with two files
changed. Steam's own Proton is never touched. Both patches are made for Valve's Wine at the tag
`experimental-wine-11.0-20261112` (commit 5b557605); whether they fit other versions is not known.
The steps are those the tested copy was built with; they have not been repeated on another PC.

| Patch | Changes | What it is for |
|---|---|---|
| `linux/wineserver-view-tree.patch` | `files/bin/wineserver` | Memory views are found by address, not by walking a list: a map or unmap took 0.36 ms, then 0.015 ms. **The important one for speed** |
| `linux/wine-placeholder-map-and-view-write-watch.patch` | `files/lib/wine/x86_64-unix/ntdll.so` | See below. For stability; optional |

The second has two parts:

- **Lost memory.** When Wine maps a section over a placeholder, it first made the placeholder's blank
  memory readable and writable. A thread using the page at that moment read zeros, or wrote into memory
  that vanished. In this project's view tests Proton's own ntdll failed 5 of 60 runs, the patched one
  0 of 100. Whether it is the cause of any reported crash is not known.
- **A write watch for mapped views** (a Wine extension, used only with `VICTORY_VIEW_WATCH=1`). It was
  much slower in the title and is **off by default**. It also makes `GetWriteWatch` answer ranges with
  holes, which Windows and unpatched Wine refuse; the runtime does not need that.

## Steps

From the repository's folder. **1.** The copy (about 2 GB), and its version:

```bash
cp -a "$HOME/.local/share/Steam/steamapps/common/Proton - Experimental" linux/proton-patched
```

```bash
cat linux/proton-patched/version
```

**2.** Wine's source of the **same date** (`experimental-11.0-20261112` here is the tag
`experimental-wine-11.0-20261112`); the wineserver and ntdll must be of the version of the rest:

```bash
git clone --depth 1 -b experimental-wine-11.0-20261112 https://github.com/ValveSoftware/wine.git ~/wine-src
```

**3.** The patches (leave the second out if you do not want it). If one does not apply, your Proton is
another version than the patch: stop there.

```bash
git -C ~/wine-src apply "$PWD/linux/wineserver-view-tree.patch"
```

```bash
git -C ~/wine-src apply "$PWD/linux/wine-placeholder-map-and-view-write-watch.patch"
```

**4.** Build (needs a C compiler, `make`, `autoconf`, `flex`, `bison`):

```bash
cd ~/wine-src && ./autogen.sh && mkdir -p ~/wine-build && cd ~/wine-build && ~/wine-src/configure --enable-win64 --without-mingw --without-x --without-freetype --without-gstreamer --without-wayland --without-vulkan --without-opengl --without-alsa --without-pulse --without-cups --without-sane --without-gphoto --without-v4l2 --without-pcap --without-usb --without-unwind --without-krb5 --without-gssapi --without-netapi --without-sdl --without-capi --without-dbus --without-ffmpeg
```

```bash
make -C ~/wine-build -j"$(nproc)" server/wineserver
```

```bash
make -C ~/wine-build -j"$(nproc)" dlls/ntdll/ntdll.so
```

**5.** Into the copy, from the repository's folder again, the old files kept beside them:

```bash
mv linux/proton-patched/files/bin/wineserver linux/proton-patched/files/bin/wineserver.orig && cp ~/wine-build/server/wineserver linux/proton-patched/files/bin/wineserver
```

```bash
N=linux/proton-patched/files/lib/wine/x86_64-unix/ntdll.so; mv "$N" "$N.orig" && cp ~/wine-build/dlls/ntdll/ntdll.so "$N"
```

The launcher takes `linux/proton-patched/` by itself. **To undo it all, delete or rename that folder.**
Steam does not update the copy: after a Proton update keep it, or do the steps again with the new date.
A wineserver of another version than the rest stops with a version mismatch in the log.
