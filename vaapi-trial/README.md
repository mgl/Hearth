# Trial: H.264 decoded by the graphics card through VA-API and cros-codecs

Not part of Clos: a throwaway program to learn whether cros-codecs 0.0.6
decodes through VA-API in WSL (Mesa's d3d12 driver), with frames allocated
by GBM. Nothing here is built by the workspace.

In WSL (Ubuntu), at most 6 cores, nothing pushed:

```sh
# 1. build packages
sudo apt-get install -y libva-dev libgbm-dev libdrm-dev pkg-config clang

# 2. build
cd vaapi-trial && cargo build --release -j 6 2>&1 | tail -5
cp ../crates/video/src/hardware/film.h264 ../crates/video/src/hardware/scene.h264 .

# 3. decode three videos; the device belongs to group render: run as root
#    (sudo -E) when the account is not in it
export GALLIUM_DRIVER=d3d12 LIBVA_DRIVER_NAME=d3d12
for f in film scene x264b; do
  echo "== $f"
  sudo -E ./target/release/essai-vaapi $f.h264 $f.yuv 2>&1 | tail -20
done
md5sum -c expected.md5
```

Report the whole output of steps 2 and 3.

If step 3 fails, run `film` again with `LIBVA_MESSAGING_LEVEL=2` and
`RUST_BACKTRACE=1`, and report as well:

```sh
ls -l /dev/dri; cat /sys/class/drm/renderD128/device/uevent 2>&1
sudo -E vainfo --display drm --device /dev/dri/renderD128 2>&1 | head -40
```

If the decode ends but the sums differ, report the sizes of the `.yuv`
files and keep the first picture of `film`:
`head -c 1382400 film.yuv > film-picture-1.yuv`.
