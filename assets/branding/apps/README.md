Bundled brand SVGs (随包本地资源) — sanitized from homarr-labs/dashboard-icons (MIT).

Source (raw GitHub, main branch), one bundled SVG per canonical app/service id:
  - chatgpt: svg/chatgpt.svg
  - claude: svg/anthropic.svg
  - gemini: svg/google-gemini.svg
  - grok: svg/grok.svg (xAI Grok mark; duplicate unreferenced id="mark" namespaced per-icon)
  - netflix: svg/netflix.svg
  - disney: svg/disney-plus.svg
  - spotify: svg/spotify.svg
  - youtube: svg/youtube.svg
  - tiktok: svg/tiktok.svg
  - telegram: svg/telegram.svg
  - x: svg/x.svg (current X mark; app-policy preset id "twitter" aliases to it)
  - instagram: svg/instagram.svg
  - github: svg/github.svg
  - steam: svg/steam.svg
  - epic-games: svg/epic-games.svg (preset id "epic" aliases to it)
  - google: svg/google.svg

Disney uses the disney-plus mark (matches the app-policy 分流/Qure Disney.png look);
the rest use the unlock/homarr look. The shared artwork is sanitized: script/comment
stripped, root width/height removed (viewBox kept so CSS sizes it), and every id +
class namespaced per-icon so multiple inlined icons never collide on one page.

riot (Riot Games, app-policy preset id "riot") has no bundled SVG — dashboard-icons
has no matching mark (its svg/riot.svg is an unrelated brand); AppIcon falls back
to emoji for it.

DO NOT hand-edit — regenerate from source SVGs if the upstream art changes.
