import 'dart:async';
import 'dart:math';

import 'package:flutter/material.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';
import 'package:provider/provider.dart';
import 'package:wakelock_plus/wakelock_plus.dart';

import '../api/api.dart';
import '../format.dart';
import '../l10n/l10n.dart';
import '../monitor/session.dart';
import '../state.dart';
import '../theme.dart';
import '../widgets/common.dart';

/// Baby monitor (Home's menu): the family's cameras to watch, or make this phone the camera.
class MonitorScreen extends StatefulWidget {
  const MonitorScreen({super.key});

  @override
  State<MonitorScreen> createState() => _MonitorScreenState();
}

class _MonitorScreenState extends State<MonitorScreen> {
  List<MonitorCamera>? _cameras;
  bool _ice = true;
  String? _error;
  Timer? _poll;

  @override
  void initState() {
    super.initState();
    _load();
    _poll = Timer.periodic(const Duration(seconds: 3), (_) => _load());
  }

  @override
  void dispose() {
    _poll?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    final s = context.read<AppState>();
    final api = s.api, fid = s.familyId;
    if (api == null || fid == null || s.serverless) return;
    try {
      final (cams, ice) = await monitorStatus(api, fid);
      if (!mounted) return;
      setState(() {
        _cameras = cams;
        _ice = ice.isNotEmpty;
        _error = null;
      });
    } on ApiException catch (e) {
      if (mounted) setState(() => _error = e.message);
    }
  }

  Future<void> _watch(MonitorCamera cam) async {
    _poll?.cancel();
    await Navigator.push(context, MaterialPageRoute<void>(builder: (_) => ViewerScreen(camera: cam)));
    if (!mounted) return;
    _load();
    _poll = Timer.periodic(const Duration(seconds: 3), (_) => _load());
  }

  Future<void> _becomeCamera() async {
    final choice = await showModalBottomSheet<(String, bool)>(
      context: context,
      isScrollControlled: true,
      builder: (_) => const _CameraSetup(),
    );
    if (choice == null || !mounted) return;
    _poll?.cancel();
    await Navigator.push(context, MaterialPageRoute<void>(builder: (_) => CameraScreen(name: choice.$1, audioOnly: choice.$2)));
    if (!mounted) return;
    _load();
    _poll = Timer.periodic(const Duration(seconds: 3), (_) => _load());
  }

  @override
  Widget build(BuildContext context) {
    final s = context.watch<AppState>();
    final pal = context.pal;
    final cams = _cameras;
    return Scaffold(
      appBar: AppBar(title: Text(l10n.monitorTitle)),
      body: Constrained(
        child: ListView(
          padding: const EdgeInsets.fromLTRB(16, 0, 16, 40),
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(4, 4, 4, 0),
              child: Text(l10n.monitorIntro, style: TextStyle(color: pal.muted, height: 1.35)),
            ),
            if (s.serverless) ...[
              const SizedBox(height: 20),
              Card(
                child: ListTile(
                  leading: Icon(Icons.cloud_off_rounded, color: pal.muted),
                  title: Text(l10n.monitorNeedsServer),
                ),
              ),
            ] else ...[
              SectionTitle(l10n.monitorCameras),
              if (_error != null)
                Card(child: ListTile(leading: Icon(Icons.error_outline_rounded, color: pal.danger), title: Text(_error!)))
              else if (cams == null)
                const Padding(padding: EdgeInsets.all(24), child: Center(child: CircularProgressIndicator()))
              else if (cams.isEmpty)
                Card(
                  child: Padding(
                    padding: const EdgeInsets.all(16),
                    child: Text(l10n.monitorNoCamera, style: TextStyle(color: pal.muted, height: 1.35)),
                  ),
                )
              else
                Card(
                  child: Column(
                    children: [
                      for (final c in cams)
                        ListTile(
                          leading: CircleAvatar(
                            backgroundColor: pal.accentSoft,
                            child: Icon(c.audioOnly ? Icons.mic_rounded : Icons.videocam_rounded, color: pal.accent),
                          ),
                          title: Text(c.name, style: const TextStyle(fontWeight: FontWeight.w600)),
                          subtitle: Text(l10n.monitorCameraSince(c.userName, c.since == null ? '' : timeOfDay(c.since!.toLocal()))),
                          trailing: const Icon(Icons.chevron_right_rounded),
                          onTap: () => _watch(c),
                        ),
                    ],
                  ),
                ),
              const SizedBox(height: 24),
              FilledButton.icon(
                onPressed: _becomeCamera,
                icon: const Icon(Icons.videocam_rounded),
                label: Text(l10n.monitorUseAsCamera),
                style: FilledButton.styleFrom(minimumSize: const Size.fromHeight(54)),
              ),
              if (cams != null && !_ice) ...[
                const SizedBox(height: 16),
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Icon(Icons.wifi_rounded, size: 18, color: pal.muted),
                    const SizedBox(width: 8),
                    Expanded(child: Text(l10n.monitorSameNetwork, style: TextStyle(color: pal.muted, fontSize: 13))),
                  ],
                ),
              ],
            ],
          ],
        ),
      ),
    );
  }
}

/// The camera's name and whether it only listens.
class _CameraSetup extends StatefulWidget {
  const _CameraSetup();

  @override
  State<_CameraSetup> createState() => _CameraSetupState();
}

class _CameraSetupState extends State<_CameraSetup> {
  final _name = TextEditingController(text: l10n.monitorDefaultName);
  bool _audioOnly = false;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  void _start() {
    final name = _name.text.trim();
    Navigator.pop(context, (name.isEmpty ? l10n.monitorDefaultName : name, _audioOnly));
  }

  @override
  Widget build(BuildContext context) => Padding(
    padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(context).bottom),
    child: SafeArea(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(20, 20, 20, 16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                CircleAvatar(backgroundColor: context.pal.accentSoft, child: Icon(Icons.videocam_rounded, color: context.pal.accent)),
                const SizedBox(width: 12),
                Expanded(child: Text(l10n.monitorUseAsCamera, style: serifStyle(20))),
              ],
            ),
            const SizedBox(height: 20),
            TextField(
              controller: _name,
              maxLength: 60,
              textCapitalization: TextCapitalization.sentences,
              decoration: InputDecoration(labelText: l10n.monitorCameraName),
              onSubmitted: (_) => _start(),
            ),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              value: _audioOnly,
              onChanged: (v) => setState(() => _audioOnly = v),
              title: Text(l10n.monitorSoundOnly),
              subtitle: Text(l10n.monitorSoundOnlyHint),
            ),
            const SizedBox(height: 12),
            FilledButton(
              onPressed: _start,
              style: FilledButton.styleFrom(minimumSize: const Size.fromHeight(54)),
              child: Text(l10n.monitorStart),
            ),
          ],
        ),
      ),
    ),
  );
}

/// A black screen that hides everything until tapped (saves the battery, no glow in the nursery).
class _Dimmer extends StatelessWidget {
  const _Dimmer({required this.onWake});
  final VoidCallback onWake;

  @override
  Widget build(BuildContext context) => Positioned.fill(
    child: GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: onWake,
      child: ColoredBox(
        color: Colors.black,
        child: SafeArea(
          child: Align(
            alignment: Alignment.bottomCenter,
            child: Padding(
              padding: const EdgeInsets.all(24),
              child: Text(l10n.monitorTapToWake, style: const TextStyle(color: Color(0x40FFFFFF), fontSize: 13)),
            ),
          ),
        ),
      ),
    ),
  );
}

/// A round button on the black monitor screens.
class _RoundButton extends StatelessWidget {
  const _RoundButton({required this.icon, required this.label, required this.onTap, this.color});
  final IconData icon;
  final String label;
  final VoidCallback? onTap;
  final Color? color;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    children: [
      Material(
        color: color ?? const Color(0x33FFFFFF),
        shape: const CircleBorder(),
        child: InkWell(
          customBorder: const CircleBorder(),
          onTap: onTap,
          child: SizedBox(width: 60, height: 60, child: Icon(icon, color: Colors.white, size: 28)),
        ),
      ),
      const SizedBox(height: 6),
      Text(label, style: const TextStyle(color: Colors.white70, fontSize: 12)),
    ],
  );
}

/// This phone is the camera: keeps the screen on, shows who is watching.
class CameraScreen extends StatefulWidget {
  const CameraScreen({super.key, required this.name, this.audioOnly = false});
  final String name;
  final bool audioOnly;

  @override
  State<CameraScreen> createState() => _CameraScreenState();
}

class _CameraScreenState extends State<CameraScreen> {
  late final CameraSession _session;
  String? _error;
  bool _started = false;
  bool _dim = false;

  @override
  void initState() {
    super.initState();
    final s = context.read<AppState>();
    _session = CameraSession(s.api!, s.familyId!, name: widget.name, audioOnly: widget.audioOnly)..addListener(_changed);
    unawaited(WakelockPlus.enable().catchError((_) {}));
    _start();
  }

  Future<void> _start() async {
    try {
      await _session.start();
      if (mounted) setState(() => _started = true);
    } on ApiException catch (e) {
      if (mounted) setState(() => _error = e.message);
    } catch (_) {
      if (mounted) setState(() => _error = l10n.monitorNoAccess);
    }
  }

  void _changed() {
    if (mounted) setState(() {});
  }

  @override
  void dispose() {
    unawaited(WakelockPlus.disable().catchError((_) {}));
    _session.removeListener(_changed);
    _session.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final n = _session.watching;
    final status = !_started
        ? null
        : !_session.listed
        ? l10n.monitorOffline
        : n == 0
        ? l10n.monitorWaiting
        : l10n.monitorWatching(n);
    return Scaffold(
      backgroundColor: Colors.black,
      body: Stack(
        children: [
          if (!widget.audioOnly && _started)
            Positioned.fill(
              child: RTCVideoView(
                _session.preview,
                objectFit: RTCVideoViewObjectFit.RTCVideoViewObjectFitCover,
                mirror: !_session.backCamera,
              ),
            )
          else if (_started)
            Center(child: Icon(Icons.mic_rounded, size: 96, color: pal.accent)),
          SafeArea(
            child: Column(
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(8, 4, 16, 0),
                  child: Row(
                    children: [
                      IconButton(
                        icon: const Icon(Icons.close_rounded, color: Colors.white),
                        tooltip: l10n.monitorStop,
                        onPressed: () => Navigator.pop(context),
                      ),
                      const SizedBox(width: 4),
                      Expanded(
                        child: Text(widget.name, style: serifStyle(20).copyWith(color: Colors.white), overflow: TextOverflow.ellipsis),
                      ),
                    ],
                  ),
                ),
                if (status != null)
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
                    child: _Chip(
                      icon: !_session.listed ? Icons.cloud_off_rounded : (n > 0 ? Icons.visibility_rounded : Icons.hourglass_empty_rounded),
                      text: status,
                      color: !_session.listed ? pal.danger : (n > 0 ? pal.accent : null),
                    ),
                  ),
                const Spacer(),
                if (_error != null)
                  Padding(
                    padding: const EdgeInsets.all(24),
                    child: Text(_error!, textAlign: TextAlign.center, style: const TextStyle(color: Colors.white, fontSize: 16)),
                  )
                else if (!_started)
                  const CircularProgressIndicator()
                else
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 24),
                    child: _Chip(icon: Icons.power_rounded, text: l10n.monitorKeepOpen),
                  ),
                const Spacer(),
                Padding(
                  padding: const EdgeInsets.only(bottom: 24),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.spaceEvenly,
                    children: [
                      if (!widget.audioOnly)
                        _RoundButton(icon: Icons.flip_camera_android_rounded, label: l10n.monitorFlip, onTap: _started ? _session.switchCamera : null),
                      _RoundButton(icon: Icons.dark_mode_rounded, label: l10n.monitorDim, onTap: _started ? () => setState(() => _dim = true) : null),
                      _RoundButton(icon: Icons.stop_rounded, label: l10n.monitorStop, color: pal.danger, onTap: () => Navigator.pop(context)),
                    ],
                  ),
                ),
              ],
            ),
          ),
          if (_dim) _Dimmer(onWake: () => setState(() => _dim = false)),
        ],
      ),
    );
  }
}

class _Chip extends StatelessWidget {
  const _Chip({required this.icon, required this.text, this.color});
  final IconData icon;
  final String text;
  final Color? color;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
    decoration: BoxDecoration(color: const Color(0x99000000), borderRadius: BorderRadius.circular(20)),
    child: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(icon, size: 16, color: color ?? Colors.white70),
        const SizedBox(width: 8),
        Flexible(child: Text(text, style: const TextStyle(color: Colors.white))),
      ],
    ),
  );
}

/// This phone watches a camera: picture, sound and a sound meter; the screen stays on.
class ViewerScreen extends StatefulWidget {
  const ViewerScreen({super.key, required this.camera});
  final MonitorCamera camera;

  @override
  State<ViewerScreen> createState() => _ViewerScreenState();
}

class _ViewerScreenState extends State<ViewerScreen> {
  late final ViewerSession _session;
  String? _error;
  bool _dim = false;

  @override
  void initState() {
    super.initState();
    final s = context.read<AppState>();
    _session = ViewerSession(s.api!, s.familyId!, widget.camera)..addListener(_changed);
    unawaited(WakelockPlus.enable().catchError((_) {}));
    _session.start().catchError((Object e) {
      if (mounted) setState(() => _error = e is ApiException ? e.message : '$e');
    });
  }

  void _changed() {
    if (mounted) setState(() {});
  }

  @override
  void dispose() {
    unawaited(WakelockPlus.disable().catchError((_) {}));
    _session.removeListener(_changed);
    _session.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final st = _session.state;
    final message = _error ??
        switch (st) {
          ViewerState.connecting => l10n.monitorConnecting(widget.camera.name),
          ViewerState.lost => l10n.monitorLost,
          ViewerState.cameraGone => l10n.monitorCameraGone,
          ViewerState.live => null,
        };
    final live = st == ViewerState.live && _error == null;
    return Scaffold(
      backgroundColor: Colors.black,
      body: Stack(
        children: [
          // Always in the tree: on the web the video element also plays the sound.
          Positioned.fill(
            child: Opacity(
              opacity: live && _session.hasVideo ? 1 : 0,
              child: RTCVideoView(_session.video, objectFit: RTCVideoViewObjectFit.RTCVideoViewObjectFitContain),
            ),
          ),
          if (live && !_session.hasVideo) Center(child: _Listening(level: _session.level)),
          SafeArea(
            child: Column(
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(8, 4, 16, 0),
                  child: Row(
                    children: [
                      const BackButton(color: Colors.white),
                      const SizedBox(width: 4),
                      Expanded(
                        child: Text(widget.camera.name, style: serifStyle(20).copyWith(color: Colors.white), overflow: TextOverflow.ellipsis),
                      ),
                    ],
                  ),
                ),
                const Spacer(),
                if (message != null) ...[
                  if (st == ViewerState.connecting || st == ViewerState.lost) const CircularProgressIndicator(),
                  const SizedBox(height: 16),
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 24),
                    child: Text(message, textAlign: TextAlign.center, style: const TextStyle(color: Colors.white, fontSize: 16)),
                  ),
                  if (st == ViewerState.cameraGone && _error == null) ...[
                    const SizedBox(height: 16),
                    OutlinedButton(
                      onPressed: _session.retry,
                      style: OutlinedButton.styleFrom(foregroundColor: Colors.white, side: const BorderSide(color: Colors.white70)),
                      child: Text(l10n.monitorTryAgain),
                    ),
                  ],
                ],
                const Spacer(),
                if (live)
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 32, vertical: 8),
                    child: _LevelMeter(level: _session.level, color: pal.accent),
                  ),
                Padding(
                  padding: const EdgeInsets.only(bottom: 24, top: 8),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.spaceEvenly,
                    children: [
                      _RoundButton(
                        icon: _session.sound ? Icons.volume_up_rounded : Icons.volume_off_rounded,
                        label: _session.sound ? l10n.monitorSoundOn : l10n.monitorSoundOff,
                        onTap: _session.toggleSound,
                      ),
                      _RoundButton(icon: Icons.dark_mode_rounded, label: l10n.monitorDim, onTap: () => setState(() => _dim = true)),
                    ],
                  ),
                ),
              ],
            ),
          ),
          if (_dim) _Dimmer(onWake: () => setState(() => _dim = false)),
        ],
      ),
    );
  }
}

/// How loud it is at the camera: a row of bars that light up.
class _LevelMeter extends StatelessWidget {
  const _LevelMeter({required this.level, required this.color});
  final double level;
  final Color color;

  static const _bars = 20;

  @override
  Widget build(BuildContext context) {
    // Speech and crying sit low on the linear scale: a square root spreads them out.
    final lit = (_bars * sqrt(level.clamp(0.0, 1.0))).round();
    return SizedBox(
      height: 18,
      child: Row(
        children: [
          const Icon(Icons.graphic_eq_rounded, color: Colors.white70, size: 18),
          const SizedBox(width: 10),
          for (var i = 0; i < _bars; i++)
            Expanded(
              child: AnimatedContainer(
                duration: const Duration(milliseconds: 150),
                margin: const EdgeInsets.symmetric(horizontal: 1.5),
                height: 6.0 + 12 * i / _bars,
                decoration: BoxDecoration(
                  color: i < lit ? (i >= _bars * 0.8 ? context.pal.danger : color) : const Color(0x33FFFFFF),
                  borderRadius: BorderRadius.circular(2),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// Sound-only camera: a circle that swells with the sound.
class _Listening extends StatelessWidget {
  const _Listening({required this.level});
  final double level;

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final grow = sqrt(level.clamp(0.0, 1.0));
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        AnimatedContainer(
          duration: const Duration(milliseconds: 200),
          width: 140 + 80 * grow,
          height: 140 + 80 * grow,
          decoration: BoxDecoration(color: pal.accent.withValues(alpha: 0.25 + 0.5 * grow), shape: BoxShape.circle),
          child: const Icon(Icons.mic_rounded, size: 64, color: Colors.white),
        ),
        const SizedBox(height: 16),
        Text(l10n.monitorListening, style: const TextStyle(color: Colors.white70)),
      ],
    );
  }
}
