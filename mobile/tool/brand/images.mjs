import {readFileSync, mkdirSync, writeFileSync} from 'node:fs';
import {dirname, join} from 'node:path';
import {crc32, deflateSync} from 'node:zlib';
import {decodePng, encodePng, resizeArea} from '../../../scripts/native-icon-images.mjs';

const [root, icon, splash] = process.argv.slice(2);
const catalog = join(root, 'ios/Runner/Assets.xcassets');
const res = join(root, 'android/app/src/main/res');
const [logo, launch] = [icon, splash].map(path => {
  const image = decodePng(readFileSync(path));
  if (!image.width || image.width !== image.height) throw Error('Expected square RGBA8 PNG');
  return image;
});

// Store icons as RGB. Even a fully opaque alpha channel can fail App Store validation.
function iosIcon(image) {
  const {width, pixels} = image;
  const png = encodePng(image);
  const header = png.subarray(0, 33);
  header[25] = 2;
  header.writeUInt32BE(crc32(header.subarray(12, 29)), 29);
  const raw = Buffer.alloc(width * (width * 3 + 1));
  let offset = 0;
  for (let i = 0; i < pixels.length; i += 4) {
    if (i % (width * 4) === 0) offset++;
    const alpha = pixels[i + 3] / 255;
    for (let c = 0; c < 3; c++) raw[offset++] = Math.round(255 + (pixels[i+c] - 255) * alpha);
  }
  const data = deflateSync(raw, {level: 9});
  const chunk = Buffer.alloc(data.length + 12);
  chunk.writeUInt32BE(data.length);
  chunk.write('IDAT', 4);
  data.copy(chunk, 8);
  chunk.writeUInt32BE(crc32(chunk.subarray(4, -4)), chunk.length - 4);
  return Buffer.concat([header, chunk, png.subarray(-12)]);
}

function save(path, bytes) {
  mkdirSync(dirname(path), {recursive:true});
  writeFileSync(path, bytes);
}
for (const [density, scale] of Object.entries({mdpi:1, hdpi:1.5, xhdpi:2, xxhdpi:3, xxxhdpi:4})) {
  save(join(res, 'mipmap-' + density, 'ic_launcher.png'), encodePng(resizeArea(logo, 48 * scale)));
  // The part of an adaptive icon that is always visible is 72 of 108 dp.
  save(join(res, 'mipmap-' + density, 'ic_launcher_foreground.png'), encodePng(resizeArea(logo, 72 * scale)));
  save(join(res, 'drawable-' + density, 'launch_image.png'), encodePng(resizeArea(launch, 96 * scale)));
}
// Outside the artwork the launcher shows the colour of its corner.
const corner = [...logo.pixels.subarray(0, 3)].map(value => value.toString(16).padStart(2, '0')).join('');
save(join(res, 'mipmap-anydpi-v26/ic_launcher.xml'), `<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@color/ic_launcher_background" />
    <foreground>
        <inset android:drawable="@mipmap/ic_launcher_foreground" android:inset="16.67%" />
    </foreground>
</adaptive-icon>
`);
save(join(res, 'values/ic_launcher_background.xml'), `<?xml version="1.0" encoding="utf-8"?>
<resources>
    <color name="ic_launcher_background">#${corner}</color>
</resources>
`);
for (const set of ['AppIcon.appiconset', 'LaunchImage.imageset']) {
  const dir = join(catalog, set);
  const {images} = JSON.parse(readFileSync(join(dir, 'Contents.json'), 'utf8'));
  for (const {filename, size, scale} of images) {
    const factor = parseFloat(scale);
    save(join(dir, filename), size
      ? iosIcon(resizeArea(logo, parseFloat(size) * factor))
      : encodePng(resizeArea(launch, 96 * factor)));
  }
}
