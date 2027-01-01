import { describe, it, expect, vi, beforeEach } from 'vitest';
import { act, renderHook, waitFor } from '@testing-library/react';
import { useDownloadedTracks } from '../useDownloadedTracks';
import type { TrackInfo } from '@/bindings';
import { createMockTrackInfo } from '@/test/factories';

const mockScanExistingTracks = vi.fn();
vi.mock('@/bindings', () => ({
  commands: {
    scanExistingTracks: (...args: unknown[]) => mockScanExistingTracks(...args),
  },
}));

const mockSeedFilePath = vi.fn();
vi.mock('@/hooks/useDownloadState', () => ({
  seedFilePath: (...args: unknown[]) => mockSeedFilePath(...args),
}));

function makeTrack(id: number): TrackInfo {
  return createMockTrackInfo({
    id,
    title: `Track ${id}`,
    user: { id: 0, username: 'Artist', avatar_url: null },
    permalink_url: `https://soundcloud.com/artist/track-${id}`,
  });
}

describe('useDownloadedTracks', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockScanExistingTracks.mockResolvedValue({});
  });

  it('returns empty set when no download path', () => {
    const tracks = [makeTrack(1), makeTrack(2)];
    const { result } = renderHook(() => useDownloadedTracks(tracks, undefined));

    expect(result.current.downloadedIds.size).toBe(0);
    expect(result.current.downloadedCount).toBe(0);
    expect(mockScanExistingTracks).not.toHaveBeenCalled();
  });

  it('returns empty set when no tracks', () => {
    const { result } = renderHook(() => useDownloadedTracks(undefined, '/downloads'));

    expect(result.current.downloadedIds.size).toBe(0);
    expect(mockScanExistingTracks).not.toHaveBeenCalled();
  });

  it('scans and returns downloaded track IDs', async () => {
    mockScanExistingTracks.mockResolvedValue({ '1': '/downloads/track-1.mp3', '3': '/downloads/track-3.mp3' });
    const tracks = [makeTrack(1), makeTrack(2), makeTrack(3)];

    const { result } = renderHook(() => useDownloadedTracks(tracks, '/downloads'));

    await waitFor(() => {
      expect(result.current.downloadedCount).toBe(2);
    });

    expect(result.current.downloadedIds.has(1)).toBe(true);
    expect(result.current.downloadedIds.has(2)).toBe(false);
    expect(result.current.downloadedIds.has(3)).toBe(true);
    expect(mockScanExistingTracks).toHaveBeenCalledWith('/downloads', ['1', '2', '3']);
    expect(mockSeedFilePath).toHaveBeenCalledWith('1', '/downloads/track-1.mp3');
    expect(mockSeedFilePath).toHaveBeenCalledWith('3', '/downloads/track-3.mp3');
  });

  it('returns empty set on scan error', async () => {
    mockScanExistingTracks.mockRejectedValue(new Error('scan failed'));
    const tracks = [makeTrack(1)];

    const { result } = renderHook(() => useDownloadedTracks(tracks, '/downloads'));

    await waitFor(() => {
      expect(mockScanExistingTracks).toHaveBeenCalled();
    });

    expect(result.current.downloadedIds.size).toBe(0);
    expect(result.current.downloadedCount).toBe(0);
  });

  it('re-scans when download path changes', async () => {
    mockScanExistingTracks.mockResolvedValue({ '1': '/downloads/track-1.mp3' });
    const tracks = [makeTrack(1), makeTrack(2)];

    const { result, rerender } = renderHook(({ path }) => useDownloadedTracks(tracks, path), { initialProps: { path: '/path-a' } });

    await waitFor(() => {
      expect(result.current.downloadedCount).toBe(1);
    });

    mockScanExistingTracks.mockResolvedValue({ '1': '/downloads/track-1.mp3', '2': '/downloads/track-2.mp3' });
    rerender({ path: '/path-b' });

    await waitFor(() => {
      expect(result.current.downloadedCount).toBe(2);
    });

    expect(mockScanExistingTracks).toHaveBeenCalledTimes(2);
  });

  it('does not count tracks of the previous list while the next one is scanned', async () => {
    mockScanExistingTracks.mockResolvedValueOnce({ '1': '/downloads/track-1.mp3' }).mockReturnValueOnce(new Promise(() => {}));

    const { result, rerender } = renderHook(({ tracks }) => useDownloadedTracks(tracks, '/downloads'), {
      initialProps: { tracks: [makeTrack(1)] },
    });
    await waitFor(() => {
      expect(result.current.downloadedCount).toBe(1);
    });

    rerender({ tracks: [makeTrack(2)] });

    expect(result.current.downloadedCount).toBe(0);
  });

  it('ignores the scan of a previous list that finishes last', async () => {
    let finishFirstScan: (found: Record<string, string>) => void = () => {};
    mockScanExistingTracks
      .mockReturnValueOnce(new Promise((resolve) => (finishFirstScan = resolve)))
      .mockResolvedValueOnce({ '2': '/downloads/track-2.mp3' });

    const { result, rerender } = renderHook(({ tracks }) => useDownloadedTracks(tracks, '/downloads'), {
      initialProps: { tracks: [makeTrack(1)] },
    });
    rerender({ tracks: [makeTrack(2)] });
    await waitFor(() => {
      expect(result.current.downloadedCount).toBe(1);
    });

    await act(async () => finishFirstScan({ '1': '/downloads/track-1.mp3' }));

    expect(result.current.downloadedIds).toEqual(new Set([2]));
    expect(result.current.downloadedCount).toBe(1);
  });
});
