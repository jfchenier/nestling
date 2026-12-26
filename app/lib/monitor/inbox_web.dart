import 'dart:async';
import 'dart:js_interop';

import 'package:web/web.dart' as web;

/// Opens the inbox at [url] with the browser's EventSource; errors and closes when the
/// connection drops.
Stream<(String, String)> openInbox(Uri url, String token) {
  web.EventSource? source;
  late StreamController<(String, String)> controller;
  controller = StreamController(
    onListen: () {
      final withToken = url.replace(queryParameters: {...url.queryParameters, 'access_token': token});
      final es = web.EventSource(withToken.toString());
      source = es;
      for (final name in ['ready', 'signal', 'ping']) {
        es.addEventListener(
          name,
          ((web.MessageEvent e) => controller.add((name, (e.data as JSString?)?.toDart ?? ''))).toJS,
        );
      }
      es.onerror = ((web.Event _) {
        es.close();
        if (!controller.isClosed) {
          controller.addError(StateError('inbox disconnected'));
          controller.close();
        }
      }).toJS;
    },
    onCancel: () => source?.close(),
  );
  return controller.stream;
}
