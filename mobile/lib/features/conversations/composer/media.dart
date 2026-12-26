import 'dart:io';

import 'package:file_picker/file_picker.dart';
import 'package:flutter/services.dart';
import 'package:image_picker/image_picker.dart';
import 'package:path_provider/path_provider.dart';
import 'package:record/record.dart';
import 'package:uuid/uuid.dart';

import '../../../contracts/api.dart';
import '../../../contracts/conversations.dart';
import 'composer.dart';

Future<List<DraftAttachment>> pickComposerMedia(MediaSource source) async {
  try {
    if (source == MediaSource.files) {
      await clearPickedCopies();
      return [
        for (final file in await FilePicker.pickFiles()) await _local(file),
      ];
    }
    final picker = ImagePicker();
    final List<XFile> images;
    if (source == MediaSource.camera) {
      final photo = await picker.pickImage(source: ImageSource.camera);
      images = [if (photo != null) photo];
    } else {
      images = await picker.pickMultiImage();
    }
    return [
      for (final image in images)
        DraftAttachment(
          localPath: image.path,
          name: image.name,
          size: await image.length(),
        ),
    ];
  } on PlatformException catch (e) {
    if (RegExp(
      'denied|permission|restricted|access_denied',
      caseSensitive: false,
    ).hasMatch(e.code)) {
      throw const ApiException(ApiErrorKind.forbidden);
    }
    rethrow;
  }
}

/// System pickers may return a content address instead of a file. Those are copied
/// here first; the draft keeps its own encrypted copy.
Future<Directory> _copies() async =>
    Directory('${(await getTemporaryDirectory()).path}/picked');

/// Removes readable copies left by an earlier pick. Also runs when the app starts.
Future<void> clearPickedCopies() async {
  final dir = await _copies();
  if (await dir.exists()) await dir.delete(recursive: true);
}

Future<DraftAttachment> _local(PlatformFile file) async {
  var path = file.path;
  if (path == null) {
    final dir = await (await _copies()).create(recursive: true);
    path = '${dir.path}/${const Uuid().v4()}';
    await file.xFile.saveTo(path);
  }
  return DraftAttachment(
    localPath: path,
    name: file.name,
    size: await File(path).length(),
  );
}

/// Only the unique temporary recording belongs to this capture. The encrypted
/// draft copy has its own lifetime, managed by DraftStore.
Future<VoiceCapture> startComposerRecording() async {
  final recorder = AudioRecorder();
  File? output;
  Future<void> release() async {
    final file = output;
    if (file != null && await file.exists()) await file.delete();
  }

  try {
    if (!await recorder.hasPermission())
      throw const ApiException(ApiErrorKind.forbidden);
    final temp = await getTemporaryDirectory();
    final file = File(
      '${temp.path}/voice-${DateTime.now().microsecondsSinceEpoch}.m4a',
    );
    output = file;
    await recorder.start(
      const RecordConfig(encoder: AudioEncoder.aacLc),
      path: file.path,
    );
    return (
      finish: () async {
        try {
          if (await recorder.stop() == null) throw const FileSystemException();
          return DraftAttachment(
            localPath: file.path,
            name: file.uri.pathSegments.last,
            size: await file.length(),
          );
        } catch (_) {
          await release();
          rethrow;
        } finally {
          await recorder.dispose();
        }
      },
      cancel: () async {
        try {
          await recorder.cancel();
        } finally {
          await recorder.dispose();
          await release();
        }
      },
      release: release,
    );
  } catch (_) {
    await recorder.dispose();
    await release();
    rethrow;
  }
}
