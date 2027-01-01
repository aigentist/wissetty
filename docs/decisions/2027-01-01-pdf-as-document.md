# PDFs are sent as documents and have their own size limit

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#405](https://github.com/aigentist/wissetty/issues/405), [#489](https://github.com/aigentist/wissetty/pull/489)

## Decision

- Attachments and the `read` tool share one detection of the file type. PNG, JPEG, WebP and GIF are images, a PDF is a document, and any other image type is an error. An SVG is text.
- A PDF stays in the domain type `Image` with its MIME type. Only the conversion for each provider turns it into the document form of that provider.
- A PDF can have 4,500,000 bytes, or `max_image_size_bytes` if that is higher. There is no separate setting.
- A model that is known as text-only gets a text note instead of a PDF, as for an image.
- OpenAI always gets the file name `document.pdf`, and Bedrock a numbered name.

## Reasons

- Stored conversations already contain PDFs as `Image` and stay readable.
- Bedrock documents 4.5 MB for a document. The limit for images, 256 KiB, is too small for most PDFs.
- Few providers report whether a model accepts PDFs, so a missing report says nothing.
- The path of the file is already in the prompt or in the tool call. Bedrock recommends a neutral name and refuses the same name twice.

## Rejected

- **A document type in the domain.** It changes the stored conversations without a visible benefit.
- **A setting for the PDF limit.** The existing setting can raise it.
- **PDFs for text-only models through the conversion of OpenRouter.** It works for one provider only and can cost a fee.
