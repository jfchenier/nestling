/// Baby monitor: one phone is the camera, others watch it.
///
/// Video and sound go straight from phone to phone (WebRTC). The server only passes the few
/// messages the phones need to connect: each phone keeps an inbox open there
/// (`/families/{id}/monitor/peers/{peer}`, see `src/monitor.rs`), and a camera is listed while its
/// inbox is open. A monitor says `hello` to the camera; the camera sends an `offer`, the monitor
/// an `answer`; both trickle `candidate`s, and say `bye` when they leave.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../api/api.dart';
import 'inbox.dart';
import 'relay_bridge.dart';

/// A camera listed by the server.
class MonitorCamera {
  MonitorCamera.fromJson(Map<String, dynamic> j)
    : id = j['id'] as String,
      name = j['name'] as String? ?? '',
      userName = j['user_name'] as String? ?? '',
      since = DateTime.tryParse(j['since'] as String? ?? ''),
      audioOnly = j['audio_only'] == true;

  final String id;
  final String name;
  final String userName;
  final DateTime? since;
  final bool audioOnly;
}

/// What `GET /families/{id}/monitor` says: the cameras, the STUN/TURN servers, and the server's
/// own relay through a WebSocket (null when it is off).
class MonitorStatus {
  MonitorStatus.fromJson(Map<String, dynamic> j)
    : cameras = [for (final c in j['cameras'] as List? ?? const []) MonitorCamera.fromJson(c as Map<String, dynamic>)],
      iceServers = [for (final s in j['ice_servers'] as List? ?? const []) Map<String, dynamic>.from(s as Map)],
      relay = j['relay'] is Map ? Map<String, dynamic>.from(j['relay'] as Map) : null;

  final List<MonitorCamera> cameras;
  final List<Map<String, dynamic>> iceServers;
  final Map<String, dynamic>? relay;

  /// Phones on different networks can still reach each other from this device.
  bool get worksApart => iceServers.isNotEmpty || (relay != null && !kIsWeb);
}

Future<MonitorStatus> monitorStatus(Api api, String familyId) async =>
    MonitorStatus.fromJson(await api.get('/families/$familyId/monitor') as Map<String, dynamic>);

/// The ICE servers for a call: the server's, plus its relay through the WebSocket on Android
/// (carried by a [RelayBridge], which the caller closes).
Future<(List<Map<String, dynamic>>, RelayBridge?)> iceFor(Api api, MonitorStatus st) async {
  final relay = st.relay;
  if (relay == null || kIsWeb) return (st.iceServers, null);
  RelayBridge? bridge;
  try {
    final base = Uri.parse(api.server);
    final url = base.replace(scheme: base.scheme == 'https' ? 'wss' : 'ws', path: relay['path'] as String? ?? '/api/v1/monitor/relay');
    bridge = await RelayBridge.start(url, api.token ?? '');
  } catch (e) {
    debugPrint('monitor relay bridge: $e');
  }
  if (bridge == null) return (st.iceServers, null);
  return (
    [
      ...st.iceServers,
      {'urls': 'turn:127.0.0.1:${bridge.port}?transport=tcp', 'username': relay['username'], 'credential': relay['credential']},
    ],
    bridge,
  );
}

String _randomId() {
  final r = Random.secure();
  return List.generate(16, (_) => r.nextInt(16).toRadixString(16)).join();
}

/// This phone's inbox: reconnects when the connection drops, and sends messages to other
/// phones' inboxes in order.
class Signaling {
  Signaling(this.api, this.familyId, {this.camera, this.audioOnly = false});

  final Api api;
  final String familyId;

  /// Set on the camera phone: the name the monitors see.
  final String? camera;
  final bool audioOnly;

  final String id = _randomId();

  /// Messages from other phones: (their inbox id, data).
  final _messages = StreamController<(String, Map<String, dynamic>)>.broadcast();
  Stream<(String, Map<String, dynamic>)> get messages => _messages.stream;

  /// Fires each time the inbox is (re)opened.
  final _ready = StreamController<void>.broadcast();
  Stream<void> get ready => _ready.stream;

  bool connected = false;
  bool _closed = false;
  StreamSubscription<(String, String)>? _sub;
  Timer? _retry, _watchdog;
  Future<void> _queue = Future.value();

  void start() {
    if (_closed) return;
    final url = api.uri('/families/$familyId/monitor/peers/$id', {
      'camera': ?camera,
      if (camera != null && audioOnly) 'audio_only': 'true',
    });
    _sub?.cancel();
    _sub = openInbox(url, api.token ?? '').listen(
      (msg) {
        _kick();
        final (event, data) = msg;
        if (event == 'ready') {
          connected = true;
          _ready.add(null);
        } else if (event == 'signal') {
          try {
            final j = jsonDecode(data) as Map<String, dynamic>;
            _messages.add((j['from'] as String, Map<String, dynamic>.from(j['data'] as Map)));
          } catch (_) {}
        }
      },
      onError: (_) => _dropped(),
      onDone: _dropped,
      cancelOnError: true,
    );
    _kick();
  }

  /// No `ping` for 40 s: the connection is dead even if it doesn't say so.
  void _kick() {
    _watchdog?.cancel();
    _watchdog = Timer(const Duration(seconds: 40), _dropped);
  }

  void _dropped() {
    connected = false;
    _watchdog?.cancel();
    _sub?.cancel();
    _sub = null;
    if (_closed) return;
    _retry?.cancel();
    _retry = Timer(const Duration(seconds: 3), start);
  }

  /// Sends [data] to the phone with inbox [to]; messages go out in the order they're sent.
  /// Completes with false when that phone isn't listening.
  Future<bool> send(String to, Map<String, dynamic> data) {
    final c = Completer<bool>();
    _queue = _queue.then((_) async {
      try {
        await api.post('/families/$familyId/monitor/peers/$to', {'from': id, 'data': data});
        c.complete(true);
      } catch (_) {
        c.complete(false);
      }
    });
    return c.future;
  }

  void close() {
    _closed = true;
    connected = false;
    _retry?.cancel();
    _watchdog?.cancel();
    _sub?.cancel();
    _messages.close();
    _ready.close();
  }
}

Map<String, dynamic> _rtcConfig(List<Map<String, dynamic>> iceServers) => {'iceServers': iceServers, 'sdpSemantics': 'unified-plan'};

/// One phone-to-phone connection; holds back the other side's candidates until its description
/// is set.
class _Link {
  _Link(this.pc);
  final RTCPeerConnection pc;
  final _pending = <RTCIceCandidate>[];
  bool _hasRemote = false;

  Future<void> setRemote(Map<String, dynamic> data) async {
    await pc.setRemoteDescription(RTCSessionDescription(data['sdp'] as String?, data['type'] as String?));
    _hasRemote = true;
    for (final c in _pending) {
      await pc.addCandidate(c);
    }
    _pending.clear();
  }

  Future<void> addCandidate(Map<String, dynamic> data) async {
    final c = RTCIceCandidate(data['candidate'] as String?, data['sdpMid'] as String?, (data['sdpMLineIndex'] as num?)?.toInt());
    if (_hasRemote) {
      await pc.addCandidate(c);
    } else {
      _pending.add(c);
    }
  }
}

Map<String, dynamic> _candidate(RTCIceCandidate c) => {
  'type': 'candidate',
  'candidate': c.candidate,
  'sdpMid': c.sdpMid,
  'sdpMLineIndex': c.sdpMLineIndex,
};

/// This phone is the camera: films and listens, and sends both to every monitor that says hello.
class CameraSession extends ChangeNotifier {
  CameraSession(this.api, this.familyId, {required this.name, this.audioOnly = false, this.backCamera = true});

  final Api api;
  final String familyId;
  final String name;
  final bool audioOnly;
  bool backCamera;

  final preview = RTCVideoRenderer();
  MediaStream? _stream;
  Signaling? _signal;
  List<Map<String, dynamic>> _ice = const [];
  RelayBridge? _bridge;
  final _links = <String, _Link>{};
  final _live = <String>{};
  StreamSubscription<(String, Map<String, dynamic>)>? _sub;

  /// Monitors watching now.
  int get watching => _live.length;

  /// The server is reachable (monitors can find this camera).
  bool get listed => _signal?.connected ?? false;

  bool _disposed = false;

  /// Opens the camera and microphone and lists this phone as a camera. Throws when the camera
  /// or microphone can't be used (permission refused).
  Future<void> start() async {
    await preview.initialize();
    final (ice, bridge) = await iceFor(api, await monitorStatus(api, familyId));
    _ice = ice;
    _bridge = bridge;
    if (_disposed) {
      await bridge?.close();
      return;
    }
    _stream = await navigator.mediaDevices.getUserMedia({
      'audio': true,
      'video': audioOnly
          ? false
          : {
              'facingMode': backCamera ? 'environment' : 'user',
              'width': {'ideal': 1280},
              'height': {'ideal': 720},
              'frameRate': {'ideal': 15},
            },
    });
    if (_disposed) {
      await _stream?.dispose();
      return;
    }
    preview.srcObject = _stream;
    final signal = _signal = Signaling(api, familyId, camera: name, audioOnly: audioOnly);
    _sub = signal.messages.listen(_onMessage);
    signal.ready.listen((_) => _changed());
    signal.start();
    _changed();
  }

  Future<void> switchCamera() async {
    final track = _stream?.getVideoTracks().firstOrNull;
    if (track == null) return;
    await Helper.switchCamera(track);
    backCamera = !backCamera;
    _changed();
  }

  Future<void> _onMessage((String, Map<String, dynamic>) msg) async {
    final (from, data) = msg;
    try {
      switch (data['type']) {
        case 'hello':
          await _drop(from);
          await _call(from);
        case 'answer':
          await _links[from]?.setRemote(data);
        case 'candidate':
          await _links[from]?.addCandidate(data);
        case 'bye':
          await _drop(from);
      }
    } catch (e) {
      debugPrint('monitor camera: $e');
    }
  }

  Future<void> _call(String monitor) async {
    final stream = _stream, signal = _signal;
    if (stream == null || signal == null) return;
    final pc = await createPeerConnection(_rtcConfig(_ice));
    final link = _links[monitor] = _Link(pc);
    pc.onIceCandidate = (c) {
      if (c.candidate != null) signal.send(monitor, _candidate(c));
    };
    pc.onConnectionState = (state) {
      if (_links[monitor] != link) return;
      switch (state) {
        case RTCPeerConnectionState.RTCPeerConnectionStateConnected:
          _live.add(monitor);
        case RTCPeerConnectionState.RTCPeerConnectionStateFailed || RTCPeerConnectionState.RTCPeerConnectionStateClosed:
          unawaited(_drop(monitor));
        default:
          _live.remove(monitor);
      }
      _changed();
    };
    for (final track in stream.getTracks()) {
      await pc.addTrack(track, stream);
    }
    final offer = await pc.createOffer();
    await pc.setLocalDescription(offer);
    await signal.send(monitor, {'type': 'offer', 'sdp': offer.sdp});
  }

  Future<void> _drop(String monitor) async {
    final link = _links.remove(monitor);
    _live.remove(monitor);
    await link?.pc.close();
    _changed();
  }

  void _changed() {
    if (!_disposed) notifyListeners();
  }

  /// Stops filming: tells the monitors and leaves the list.
  Future<void> stop() async {
    final signal = _signal;
    if (signal != null) {
      await Future.wait([for (final m in _links.keys) signal.send(m, {'type': 'bye'})]).timeout(const Duration(seconds: 2), onTimeout: () => []);
    }
    for (final l in _links.values) {
      await l.pc.close();
    }
    _links.clear();
    _live.clear();
    await _sub?.cancel();
    signal?.close();
    _signal = null;
    for (final t in _stream?.getTracks() ?? <MediaStreamTrack>[]) {
      await t.stop();
    }
    await _stream?.dispose();
    _stream = null;
    await _bridge?.close();
    _bridge = null;
  }

  @override
  void dispose() {
    _disposed = true;
    unawaited(stop().whenComplete(preview.dispose));
    super.dispose();
  }
}

enum ViewerState { connecting, live, lost, cameraGone }

/// This phone watches a camera.
class ViewerSession extends ChangeNotifier {
  ViewerSession(this.api, this.familyId, this.camera);

  final Api api;
  final String familyId;
  final MonitorCamera camera;

  final video = RTCVideoRenderer();
  ViewerState state = ViewerState.connecting;

  /// How loud it is at the camera, 0 to 1 (updated a few times a second).
  double level = 0;

  /// This phone plays the camera's sound.
  bool sound = true;

  /// The camera sends a picture.
  bool get hasVideo => _remote?.getVideoTracks().isNotEmpty ?? false;

  Signaling? _signal;
  List<Map<String, dynamic>> _ice = const [];
  RelayBridge? _bridge;
  _Link? _link;
  MediaStream? _remote;
  Timer? _tick;
  DateTime _lastHello = DateTime(2000);
  DateTime? _since;
  bool _disposed = false;
  StreamSubscription<(String, Map<String, dynamic>)>? _sub;

  Future<void> start() async {
    await video.initialize();
    final (ice, bridge) = await iceFor(api, await monitorStatus(api, familyId));
    _ice = ice;
    _bridge = bridge;
    if (_disposed) {
      await bridge?.close();
      return;
    }
    if (!kIsWeb) unawaited(Helper.setSpeakerphoneOn(true).catchError((_) {}));
    final signal = _signal = Signaling(api, familyId);
    _sub = signal.messages.listen(_onMessage);
    signal.ready.listen((_) {
      if (state != ViewerState.live) _hello();
    });
    signal.start();
    _tick = Timer.periodic(const Duration(milliseconds: 400), (_) => _onTick());
  }

  /// Asks the camera for its picture and sound (again, after a lost connection).
  Future<void> _hello() async {
    final signal = _signal;
    if (signal == null || !signal.connected) return;
    _lastHello = DateTime.now();
    final ok = await signal.send(camera.id, {'type': 'hello'});
    if (!ok) _set(ViewerState.cameraGone);
  }

  /// Retry now (the "try again" button).
  void retry() {
    _set(ViewerState.connecting);
    _hello();
  }

  void toggleSound() {
    sound = !sound;
    for (final t in _remote?.getAudioTracks() ?? <MediaStreamTrack>[]) {
      t.enabled = sound;
    }
    _changed();
  }

  Future<void> _onMessage((String, Map<String, dynamic>) msg) async {
    final (from, data) = msg;
    if (from != camera.id) return;
    try {
      switch (data['type']) {
        case 'offer':
          await _answer(data);
        case 'candidate':
          await _link?.addCandidate(data);
        case 'bye':
          await _close();
          _set(ViewerState.cameraGone);
      }
    } catch (e) {
      debugPrint('monitor viewer: $e');
    }
  }

  Future<void> _answer(Map<String, dynamic> offer) async {
    final signal = _signal;
    if (signal == null) return;
    await _close();
    final pc = await createPeerConnection(_rtcConfig(_ice));
    final link = _link = _Link(pc);
    pc.onIceCandidate = (c) {
      if (c.candidate != null) signal.send(camera.id, _candidate(c));
    };
    pc.onTrack = (e) {
      if (_link != link || e.streams.isEmpty) return;
      _remote = e.streams.first;
      video.srcObject = _remote;
      for (final t in _remote!.getAudioTracks()) {
        t.enabled = sound;
      }
      _changed();
    };
    pc.onConnectionState = (s) {
      if (_link != link) return;
      switch (s) {
        case RTCPeerConnectionState.RTCPeerConnectionStateConnected:
          _since = null;
          _set(ViewerState.live);
        case RTCPeerConnectionState.RTCPeerConnectionStateDisconnected || RTCPeerConnectionState.RTCPeerConnectionStateFailed:
          _since ??= DateTime.now();
          _set(ViewerState.lost);
        default:
      }
    };
    await link.setRemote(offer);
    final answer = await pc.createAnswer();
    await pc.setLocalDescription(answer);
    await signal.send(camera.id, {'type': 'answer', 'sdp': answer.sdp});
  }

  Future<void> _onTick() async {
    // Not connected for a while: say hello again (the camera makes a new connection).
    final waiting = state == ViewerState.connecting || state == ViewerState.lost;
    if (waiting && DateTime.now().difference(_lastHello) > const Duration(seconds: 8)) unawaited(_hello());
    final pc = _link?.pc;
    if (pc == null || state != ViewerState.live) {
      if (level != 0) {
        level = 0;
        _changed();
      }
      return;
    }
    try {
      for (final r in await pc.getStats()) {
        final v = r.values;
        if ((r.type == 'inbound-rtp' || r.type == 'track') && v['kind'] == 'audio' && v['audioLevel'] is num) {
          final l = (v['audioLevel'] as num).toDouble().clamp(0.0, 1.0);
          // Rises at once, falls slowly, like a needle.
          level = l > level ? l : level * 0.6 + l * 0.4;
          _changed();
          break;
        }
      }
    } catch (_) {}
  }

  /// When the connection to the camera was lost (null while live).
  DateTime? get lostSince => state == ViewerState.lost ? _since : null;

  void _set(ViewerState s) {
    if (state == s) return;
    state = s;
    _changed();
  }

  void _changed() {
    if (!_disposed) notifyListeners();
  }

  Future<void> _close() async {
    final link = _link;
    _link = null;
    _remote = null;
    video.srcObject = null;
    await link?.pc.close();
  }

  @override
  void dispose() {
    _disposed = true;
    _tick?.cancel();
    final signal = _signal;
    unawaited(() async {
      if (signal != null && _link != null) await signal.send(camera.id, {'type': 'bye'}).timeout(const Duration(seconds: 2), onTimeout: () => false);
      await _sub?.cancel();
      signal?.close();
      await _close();
      await _bridge?.close();
      await video.dispose();
    }());
    super.dispose();
  }
}
