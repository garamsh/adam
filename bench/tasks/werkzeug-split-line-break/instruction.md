The Python project in `/app` is a library for web applications.

A large multipart form can come out damaged: when a chunk of the input ends between the `\r`
and the `\n` of a line break inside or right after a field's data, a byte of the line break
can end up in the value, or be lost.

Fix it in the decoder, `werkzeug.sansio.multipart.MultipartDecoder`: a field's value must be
the same however the input is cut into chunks. A `Data` event that has more data after it
must not end in a `\r`; the decoder keeps that byte for the next event, even if the `\n`
has not arrived yet. The existing tests must still pass, except where one expects such a `\r`
to be handed out at once.
