# Lettering rules

How the typesetter places translated text, and why. The rules follow common
scanlation practice, checked against *AnonBlack's Typesetting Guide* (Typesetting
101–304, the font guide, and the Scanlator's Guide to Translation chapters), read
on MangaDex in December 2026. The guide's pages are not stored in this repository.

## What the app does

| Practice | How the app follows it | Where |
|---|---|---|
| Centre the text in the bubble, not too high or low | The block is centred on the middle half of the bubble, so a tail does not pull it off | `typeset/src/area.rs` |
| Shape the block: widest in the middle, or a neat block | Each line gets the width the bubble has at that height; lines are kept even | `typeset/src/lib.rs` `even` |
| Not too big, not too small, room to breathe | A margin inside the outline; one size per page for ordinary dialogue (at most 1.2 × the page's typical size); a minimum size, below which the line is flagged rather than shrunk | `core/src/stages.rs` `typeset` |
| Split lines where a reader pauses | A line may end after a sentence or a comma at a small bonus; ending on *a, the, to, of, my, and, I…* costs a little (English) | `typeset/src/text.rs` `break_cost` |
| Never leave punctuation, a tilde or a closing mark alone on a line | They are glued to the word before them | `text.rs` `no_line_start` |
| Don't split words if you can avoid it | Whole words first. A word is split at a syllable only when (a) whole words would leave a short word stranded and the split costs almost no size, or (b) whole words would leave the text small (under 1.4 × the minimum size) and the split gains at least 15 % | `lib.rs` `layout` |
| Split long words at syllables, never mid-sound | Syllables come from the TeX hyphenation patterns (the `hypher` crate). Words under 7 letters, names, and contractions are never split; each end keeps three letters | `text.rs` `syllables` |
| Shout it loud; don't make exclamations too small | Each line's original lettering size is measured from the text mask. A line lettered 1.35 × larger than the page's usual dialogue keeps that size, up to 2 ×; with an exclamation mark, or at nearly 2 ×, it is a shout and gets the shout font | `stages.rs` `loudness`, `is_shout` |
| Look at the raw for size | The same measure keeps small asides and whispers (0.75 × or less) smaller than the dialogue around them | `stages.rs` `loudness` |
| Font roles: dialogue, shouts, narration and side text, sound effects | Profile settings `font`, `shout_font`, `box_font`, `sfx_font`; per-region overrides in the editor. A shout outside a bubble gets the shout font | `stages.rs` `role_font` |
| Same fonts in every chapter | Fonts live in the profile, which a project keeps | `profile.rs` |
| Strokes on text over art | A white or black outline when the text sits on art rather than a plain bubble | `stages.rs` `surroundings` |
| Hearts, stars and notes: keep them with the text | ♥ ♡ ☆ ★ ♪ and anything else the font lacks come from the bundled Noto Sans JP, glued to the word before | `lib.rs` `shape` |
| Comic lettering: capitals, the crossbar I only for the pronoun | All capitals by default; with Comic Neue, a plain I inside words | `text.rs` `plain_i` |
| No translator's notes or commentary on the page | The translation prompt forbids notes and commentary | `prompts/translate.system.md` |
| Translation: natural English, sentences split across bubbles reordered, puns by function, katakana by meaning | Rules in the translation prompt for general-purpose models. PLaMo takes one line at a time and does not see them | `prompts/translate.system.md` |

## What it does not do yet

- **Fonts.** The guide's standards (Wild Words, Anime Ace, CC Astro City) may not
  be redistributed. Comic Neue, the bundled default, is a Comic Sans redesign, the
  look the guide warns against. Put a lettering font you are licensed to use in
  `~/.manga-translator/fonts` and choose it in the profile.
- **Telling narration from handwritten side notes, and thoughts from speech.**
  The detector only knows text inside a bubble from text outside one, so
  narration boxes and side notes share the box font, and thought bubbles get
  the dialogue font.
- **Curved, warped or skewed text** on banners, signs and phone screens.
- **Scattered shouts** (letters placed one by one) and **cut-off text** behind a
  foreground object.
- **Double or patterned strokes.**
- **Leaving out punctuation for effect** is left to the translation; the
  typesetter never adds or removes punctuation.
