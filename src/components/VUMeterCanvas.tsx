import { useEffect, useRef } from 'react';

export interface VUMeterCanvasProps {
  channelIndex: number;
  metersRef: React.RefObject<Float32Array>;
  width?: number;
  height?: number;
}

const CLIP_HEIGHT_PX = 14;
const CLIP_HOLD_MS = 2000;
const MIN_DB = -60.0;

function linearToMeterRatio(linear: number): number {
  if (!Number.isFinite(linear) || linear <= 1e-6) {
    return 0;
  }
  const db = 20 * Math.log10(linear);
  const clamped = Math.min(0, Math.max(MIN_DB, db));
  return (clamped - MIN_DB) / -MIN_DB;
}

function dbToY(db: number, topY: number, meterHeight: number): number {
  const ratio = (db - MIN_DB) / -MIN_DB;
  return Math.round(topY + meterHeight * (1 - ratio)) + 0.5;
}

export function VUMeterCanvas({
  channelIndex,
  metersRef,
  width = 28,
  height = 200,
}: VUMeterCanvasProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const clipUntilRef = useRef<number>(0);

  useEffect(() => {
    const container = containerRef.current;
    const canvas = canvasRef.current;
    if (!container || !canvas) return;

    const ctx = canvas.getContext('2d', { alpha: false });
    if (!ctx) return;

    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    let rafId = 0;
    let isSkipped = false;

    const drawFrame = () => {
      const now = performance.now();
      const buf = metersRef.current;
      const base = channelIndex * 4;
      const peakL = buf ? buf[base] : 0;
      const peakR = buf ? buf[base + 1] : 0;
      const backendClip = buf ? buf[base + 2] > 0.5 : false;

      if (backendClip || peakL > 0.9440609 || peakR > 0.9440609) {
        clipUntilRef.current = now + CLIP_HOLD_MS;
      }
      const isClipActive = now < clipUntilRef.current;

      // Pitch Black background
      ctx.fillStyle = '#000000';
      ctx.fillRect(0, 0, width, height);

      // Top CLIP block (> -0.5 dB, 2s peak hold)
      ctx.strokeStyle = 'rgba(255, 255, 255, 0.25)';
      ctx.lineWidth = 1;
      if (isClipActive) {
        ctx.fillStyle = '#FFFFFF';
        ctx.fillRect(0, 0, width, CLIP_HEIGHT_PX);
        ctx.fillStyle = '#000000';
        ctx.font = "700 8px 'Helvetica Neue', 'Helvetica', 'HelveticaLocal', Arial, sans-serif";
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText('CLIP', width / 2, CLIP_HEIGHT_PX / 2 + 0.5);
      } else {
        ctx.strokeRect(0.5, 0.5, width - 1, CLIP_HEIGHT_PX - 1);
        ctx.fillStyle = 'rgba(255, 255, 255, 0.3)';
        ctx.font = "400 7px 'Helvetica Neue', 'Helvetica', 'HelveticaLocal', Arial, sans-serif";
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText('CLIP', width / 2, CLIP_HEIGHT_PX / 2 + 0.5);
      }

      const meterTop = CLIP_HEIGHT_PX + 4;
      const meterHeight = Math.max(10, height - meterTop);
      const gap = 2;
      const barWidth = Math.floor((width - gap) / 2);

      // Meter track outlines
      ctx.strokeStyle = 'rgba(255, 255, 255, 0.25)';
      ctx.strokeRect(0.5, meterTop + 0.5, barWidth - 1, meterHeight - 1);
      ctx.strokeRect(barWidth + gap + 0.5, meterTop + 0.5, barWidth - 1, meterHeight - 1);

      // Solid white L/R signal bars
      const ratioL = linearToMeterRatio(peakL);
      const ratioR = linearToMeterRatio(peakR);
      const fillH_L = Math.round(meterHeight * ratioL);
      const fillH_R = Math.round(meterHeight * ratioR);

      ctx.fillStyle = '#FFFFFF';
      if (fillH_L > 0) {
        ctx.fillRect(0, meterTop + meterHeight - fillH_L, barWidth, fillH_L);
      }
      if (fillH_R > 0) {
        ctx.fillRect(barWidth + gap, meterTop + meterHeight - fillH_R, barWidth, fillH_R);
      }

      // Reference lines at -6 dB and -12 dB
      ctx.strokeStyle = 'rgba(255, 255, 255, 0.3)';
      ctx.beginPath();
      const y6 = dbToY(-6, meterTop, meterHeight);
      const y12 = dbToY(-12, meterTop, meterHeight);
      ctx.moveTo(0, y6);
      ctx.lineTo(width, y6);
      ctx.moveTo(0, y12);
      ctx.lineTo(width, y12);
      ctx.stroke();

      if (!isSkipped && !document.hidden) {
        rafId = window.requestAnimationFrame(drawFrame);
      } else {
        rafId = 0;
      }
    };

    const startLoop = () => {
      if (rafId === 0 && !isSkipped && !document.hidden) {
        rafId = window.requestAnimationFrame(drawFrame);
      }
    };

    const stopLoop = () => {
      if (rafId !== 0) {
        window.cancelAnimationFrame(rafId);
        rafId = 0;
      }
    };

    const onContentVisibilityChange = (event: Event) => {
      const skipped = (event as Event & { skipped?: boolean }).skipped === true;
      isSkipped = skipped;
      if (skipped) {
        stopLoop();
      } else {
        startLoop();
      }
    };

    const onVisibilityChange = () => {
      if (document.hidden) {
        stopLoop();
      } else {
        startLoop();
      }
    };

    container.addEventListener('contentvisibilityautostatechange', onContentVisibilityChange);
    document.addEventListener('visibilitychange', onVisibilityChange);
    startLoop();

    return () => {
      stopLoop();
      container.removeEventListener('contentvisibilityautostatechange', onContentVisibilityChange);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    };
  }, [channelIndex, height, metersRef, width]);

  return (
    <div
      ref={containerRef}
      className="vu-canvas-container shrink-0"
      style={{ width: `${width}px`, height: `${height}px` }}
    >
      <canvas
        ref={canvasRef}
        aria-label={`Channel ${channelIndex} VU meter`}
        style={{ width: `${width}px`, height: `${height}px`, display: 'block' }}
      />
    </div>
  );
}
