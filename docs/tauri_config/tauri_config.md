# Important notes re. `tauri.conf.json`

---

## Security x CSP considerations

### Tower Animation

Because the [`@tari-project/tari-tower`](https://www.npmjs.com/package/@tari-project/tari-tower) package inlines its assets and has three.js x WebGL scripts, we need CSP sources for it.

- `worker-src 'self' blob:` enables dynamic script loading from the tower package
- `blob:` and `data:` sources allow inlined textures and models
- `script-src` allows only `'self'` and `'wasm-unsafe-eval'`; there is no `'unsafe-eval'`

---

### WS connections

- `connect-src` allows secure socket communication
- `wss://ut.tari.com` specific endpoint for airdrop ws

---

### Using [`styled-components`](https://styled-components.com)

`styled-components` has no static export, so we need CSP sources to use it - [relevant issue conversation in Tauri repo](https://github.com/tauri-apps/tauri/discussions/8578#discussioncomment-8131586)

- `'unsafe-inline'` in `style-src`
- `dangerousDisableAssetCspModification: ["style-src"]` for style injection

### Profile Images

because we added `img-src` for images (to handle the animation's inlined assets) we need to add a source for twitter (didn't want to leave it open-ended for just any images)
We need to support profile pictures from multiple sources:

- `https://*.twimg.com` - Twitter profile picture domain
- `https://lh3.googleusercontent.com` - Google profile picture domain
- `data:` and `blob:` for handling inlined images

### Others worth noting i.e. don't remove

- `'self'` - Local application connections
- `tauri:` and `ipc:` - Internal Tauri and inter-process communication
- `https:` in `default-src` and `connect-src` - Maintained for backward compatibility
- `object-src 'none'` - no plugins or embedded objects
