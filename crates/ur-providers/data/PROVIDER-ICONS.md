# Provider marks

`provider_icons.json` contains SVG fragments adapted from the
[`@lobehub/icons-static-svg` 1.107.0 package](https://www.npmjs.com/package/@lobehub/icons-static-svg/v/1.107.0).
The upstream source revision is [`979a584b`](https://github.com/lobehub/lobe-icons/tree/979a584b5e04a0354532c3ec296092ce57d9a9c9).
The [MIT notice](LOBE-ICONS-LICENSE) applies to these assets. Brand names and
marks belong to their respective owners and identify upstream services.

Additional marks are adapted from [OmniRoute’s provider assets at `75cc6eb`](https://github.com/cheaper-inference/OmniRoute/tree/75cc6eb1b9a5a4f1848dc422ec18eeab2ab4391d/public/providers).
See the [OmniRoute MIT notice](OMNIROUTE-LICENSE).

The pack uses square view boxes and mostly `currentColor` for light and dark themes. CodeBuddy keeps its alternate color design so it can be distinguished from WorkBuddy's mark.
Keys are catalog icon slugs, except where a provider ID selects a more specific
brand mark. Keep all fragments self-contained and free of scripts, styles,
external references and event handlers. Desktop checks the pack with Rune's
SVG validator. The web console uses the same bundled art via a same-origin
SVG sprite. Providers without a matching mark retain an initials tile.
