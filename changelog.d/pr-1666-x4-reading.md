### Fixed

- **Wi-Fi shows when a search is in progress.** If the first scan finds
  no networks, the open Wi-Fi page tries once more while the radio is free.
- **Menus show Cyrillic letters.** PaperPaw Sans now includes Cyrillic in
  its bitmap fonts, including Ё and ё in network names and book titles.
- **Large EPUBs can open with less memory on the X4.** The reader keeps
  large stylesheets and long chapter lists on the card. It can reach
  chapters beyond the first 4,096 and use temporary storage to convert
  a chapter when memory is tight.
- **Page counting can resume after an interrupted write.** The reader
  checks the last page before continuing and can repair a partial record.

### Changed

- **Faster page turns on the original X4.** The reader prepares nearby
  text and starts loading the next chapter while you read. Display →
  Faster page turns uses the Quick refresh for reading. Turn it off if
  traces of letters bother you. Full clears keep their usual interval.
- **Back can reuse a previous layout or a completed page index.** The reader
  checks its position before using a page from the index. Book caches and
  page counts rebuild once after this update. Applying more publisher
  styles can change page numbers.
- **The reader consults the card less often for hyphenation.** Short
  patterns from more dictionaries, including English and Russian, now
  fit in the existing cache.
- **Progressive JPEGs use less temporary memory on the X4.** The decoder
  checks available memory when choosing an image scale.
- Plugins can count pages with `layout::measure_page`, check for pending
  input with `native::work::should_yield` and inspect the next ZIP chunk
  with `zip::EntryReader::peek`. Linked hosts can supply a free memory
  estimate to `image::heap_free` and support `native::canvas::Mask` for
  preparing monochrome text.
