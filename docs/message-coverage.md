# Message display coverage

## Live messages and history

Open chats receive sends and reactions from other front ends through the
daemon. A revoke removes the original content and clears its preview. Polls
and events keep their encrypted replies in SQLite. Opening a chat restores
the totals and the current account’s selections, including polls created by
the account in a group. Event cards show the time, location, cancellation,
WhatsApp call link, response totals and attendee list. When a poll or
event is the newest message, its chat preview shows the current voter or
response count. Updates to older items leave the newer preview in place.

Set `OXIDEZAP_LOG=info,oxidezap_session=debug,oxidezap_daemon=debug` to
trace `[hook:poll_vote]`, `[hook:event_rsvp]`, `[hook:revoke]`,
`[hook:reaction]`, `[hook:sticker_reaction]` and `[send:<kind>]`.
The desktop logger checks this variable before `RUST_LOG`.

## Media

* Albums reserve space for pending children, show up to four tiles and
  keep navigation within the album. Use Left and Right in the chat gallery
  or Media Hub to move in the same order as the on-screen controls.
* Documents keep their file name, format and size even when the file is
  a picture. Open previews supported images and text inside the app.
  Save as uses the platform's file picker or browser download.
* A forwarded channel post keeps its
  source and opens a channel preview without following the channel.
* View-once cards fetch media on tap. Text, pictures, audio and video open
  in the client. Document previews support images and UTF-8 text up to
  1 MiB. For binary documents the viewer can show the sender’s embedded
  preview. Open unsupported formats and unavailable payloads on the phone.
  The viewer closes on lock, chat change or revoke. Its contents stay out
  of the shared gallery, notifications, quotes, search and CLI exports.
  The original message remains in the account database. This describes
  local display behavior and does not guarantee remote deletion.
* Animated WebP stickers retain up to 48 frames within the decoded image
  budget. Stickers with sound start muted. Playing one stops the previous
  sticker or voice note. Open a reaction to see who reacted, join it or
  remove your own reaction. History retains the download reference and
  loads the sticker when it becomes visible. Older rows containing only
  a placeholder need a history replay with the missing reference.
* Open a pack to preview, send or save its stickers. Saved packs belong
  to the current account. The reader accepts stored and deflated WebP
  entries, at most 64 entries, 2 MiB per entry and 24 MiB total. It checks
  archive paths, lengths and checksums before exposing stickers.

## Interactive cards

Business messages are projected once from decoded protobuf in `chat-store::business`.
Live reception and durable hydration share that projection. `core::BusinessContent`
travels with the GUI daemon events. CLI DTOs receive the same card as a
readable summary. Existing rows with missing template text are rendered from their
stored proto without a migration. Their old FTS entries are not rebuilt.

| Content | Display |
| --- | --- |
| Hydrated template, direct field or format oneof | Header, formatted body, footer, quick replies, links, phone numbers, media attachments and location label |
| Interactive template, standalone interactive | Header, subtitle, formatted text, header attachment or inline thumbnail, quick replies, links, phone numbers, copy codes and single-select lists |
| Legacy buttons, lists | Button replies and a section picker with row descriptions |
| Template/button/list/interactive response | Display text, never response IDs or native-flow JSON |
| HSM with hydrated template | Same hydrated card projection |
| Question | Prompt and free-text reply linked by message key |
| Native choice form | Version 2 `a2ui_form` single and multiple selection, default choices and submission by option ID |
| OxideZap form | Text fields, single or multiple choice, toggles and submission |
| Untranslated template | Explanation that translation requires the phone |
| Carousel | Horizontal cards with text and supported native buttons. Open attachments on the phone. |

The GUI shows the destination before opening an HTTP or HTTPS link or handing a
phone number to the system dialer. Copying a code requires a click. The daemon
checks replies against the original stored message and rejects unknown choices,
missing required fields and revoked messages. A quick reply to a native button
includes the zero-based button index and, for carousels, the card index.

The CLI sends a native `form_message` for up to three optional choice fields
with up to five options each. Other forms use the `oxidezap_form` schema, which
other clients may ignore. For native choice fields, use the phone to enter a
custom answer. Encrypted Meta Flows and Bloks require the phone.

Business attachments are lazy and use the existing media cache/download guards,
including cached-only access while offline. Inline thumbnails need no fetch.

Projection limits are 32 wrapper layers, 16 KiB per text field, 20 choices,
512 bytes per choice label, 16 KiB per button JSON and 10 carousel cards. Text is
truncated at UTF-8 boundaries. Carousel text shares one 16 KiB aggregate budget.
No flow identifiers or unrecognized parameter objects become fallback text.

Poll v5/v6 voting, untranslated template localization, carousel media,
shop and collection actions, Bloks widgets and server-driven flows
remain unsupported.

## CLI examples

Replace the synthetic recipient before sending. The CLI accepts a phone number,
a JID or an unambiguous name. Each form field has a unique ID. Marking a toggle
as required means it must be checked.

```fish
oxidezap-cli send text --to Example --view-once 'Gate B'
oxidezap-cli send file --to Example --view-once map.jpg
oxidezap-cli send voice --to Example --view-once note.ogg
oxidezap-cli send sticker --to Example --audio sound.ogg wave.webp
oxidezap-cli send channel-forward --to Example --channel 100@newsletter --name News --server-message-id 42 'Post'
oxidezap-cli send buttons --to Example 'Confirm delivery?' --button Yes --button No
oxidezap-cli send list --to Example 'Pick a time' --sections '[{"title":"Hours","rows":[{"id":"am","title":"Morning","description":"Before noon"}]}]'
oxidezap-cli send interactive --to Example 'Discount' --content '{"buttons":[{"type":"cta_copy","display_text":"Copy code","copy_code":"SAVE"}]}'
oxidezap-cli send interactive --to Example 'Menu' --content '{"carousel":[{"body":"Tea","buttons":[{"type":"quick_reply","id":"tea","display_text":"Choose tea"}]},{"body":"Coffee","buttons":[{"type":"quick_reply","id":"coffee","display_text":"Choose coffee"}]}]}'
oxidezap-cli send form --to Example 'Pickup' --form '{"title":"Booking","fields":[{"id":"name","label":"Name","input":"text","required":true},{"id":"size","label":"Size","input":{"single_choice":["S","M"]}},{"id":"days","label":"Days","input":{"multi_choice":["Mon","Tue"]}},{"id":"confirm","label":"Confirm","input":"toggle"}]}'
oxidezap-cli send question --to Example 'What time works for you?'
oxidezap-cli send answer --to Example --reply-to QUESTION_ID --text 'Tomorrow morning'
oxidezap-cli send answer --to Example --reply-to BUTTONS_ID --button 1
oxidezap-cli send answer --to Example --reply-to CAROUSEL_ID --response '{"quick_reply":{"card":0,"id":"tea"}}'
```

## Protocol evidence

Checked 2026-10-26 against whatspec
[`c581c20`](https://github.com/oxidezap/whatspec/tree/c581c20a9d0605df49abf297f2e7cfc04ccf1ff7),
schema `4.4.0`, WhatsApp Web `2.3000.1047483476`. All 579 preserved bundles matched
the lock's sizes and SHA-256 values. Bundle-set hash
`05609307e68b0f6ccfd2a121a573049999e38b752cfe7155ebbe5c661805751b`;
[release asset](https://github.com/oxidezap/whatspec/releases/download/bundle-store/bundles-2.3000.1047483476-05609307e68b0f6ccfd2a121a573049999e38b752cfe7155ebbe5c661805751b.tar.xz).

AST-extracted modules in bundle
`09d91fdc4089c50ab1d35dd6c796ee82ef4c3296710316d20383c85738b871b8`:

| Module | Byte range | Observed behavior |
| --- | --- | --- |
| `WAWebParseTemplateMessageProto` | 4631735..4635211 | Interactive-template dispatch first, otherwise hydratedTemplate then hydratedFourRowTemplate; content/footer/title and header media |
| `WAWebParseInteractiveMessageProto` | 4475063..4482388 | Body/footer/header fields; media guarded by hasMediaAttachment; type/version/native-flow validation and phone-only fallback |
| `WAWebParseTemplateButtonReplyMessageProto` | 4535672..4536276 | Display text is separate from selected ID/index |

The same snapshot defines the choice form and quick reply formats. Byte ranges
below refer to the local bundles by SHA-256 prefix.

| Module | Bundle | Byte range | Observed behavior |
| --- | --- | --- | --- |
| `WAWebMultiStepFormPayloadParser` | `09d91fdc4089` | 4464826..4467118 | Version 2 choice form structure and limits |
| `WAWebMultiStepFormResponseUtils` | `7d75ce3fb8d9` | 126251..128593 | Form response version 1 with option IDs in JSON and readable labels in the body |
| `WAWebGetInteractiveCtaActions` | `f588ee2f033b` | 4496301..4502296 | Native button indices follow the button array |
| `WAWebGetInteractiveActionsFromButtons` | `012a3b924a76` | 711208..730401 | Quick reply selection and zero-based carousel card position |
| `WAWebSendTextMsgChatAction` | `f588ee2f033b` | 3480066..3490343 | A selected button index produces a template reply |
| `WAWebGenerateTemplateButtonReplyMessageProto` | `f588ee2f033b` | 1313324..1313649 | Selected ID, label, index and optional carousel index |
| `WAWebQuestionsGenerateQuestionResponseMessageProto` | `f588ee2f033b` | 1318469..1318710 | Original message key and answer text |

The official Web parser applies relay/business verification, feature gates and
native-flow validation before actions. The module descriptions above are static observations
of one preserved Web version, not authenticated execution or a server contract.
Committed fixtures are synthetic.
