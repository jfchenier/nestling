import 'dart:async';
import 'dart:convert';

import 'package:http/http.dart' as http;

/// Opens the inbox at [url]; the stream ends (or errors) when the connection drops.
Stream<(String, String)> openInbox(Uri url, String token) {
  final client = http.Client();
  late StreamController<(String, String)> controller;
  controller = StreamController(
    onListen: () async {
      try {
        final req = http.Request('GET', url)
          ..headers['authorization'] = 'Bearer $token'
          ..headers['accept'] = 'text/event-stream';
        final res = await client.send(req);
        if (res.statusCode != 200) throw StateError('inbox returned ${res.statusCode}');
        var event = 'message';
        final data = StringBuffer();
        await for (final line in res.stream.transform(utf8.decoder).transform(const LineSplitter())) {
          if (line.startsWith('event:')) {
            event = line.substring(6).trim();
          } else if (line.startsWith('data:')) {
            data.write(line.substring(5).trimLeft());
          } else if (line.isEmpty) {
            controller.add((event, data.toString()));
            event = 'message';
            data.clear();
          }
        }
        await controller.close();
      } catch (e) {
        if (!controller.isClosed) {
          controller.addError(e);
          await controller.close();
        }
      }
    },
    onCancel: () => client.close(),
  );
  return controller.stream;
}
