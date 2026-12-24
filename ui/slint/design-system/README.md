# Shared Slint assets

- [tokens.slint](tokens.slint) defines light and dark colors, the display font and spacing.
- [labels.slint](labels.slint) is generated from the five locale catalogs by [prepare-ui.py](../tool/prepare-ui.py).
- [surface-card.slint](surface-card.slint) supplies a frame for content provided by each page.
- [home-cards.slint](../screens/home-cards.slint) supplies the traffic trend card shared by Home and the desktop Dashboard.

Size components against the usable pane. Send business actions to the Rust owner through callbacks.
