package app.ister.transcoder.bitmapsub;

import app.ister.transcoder.Ref;

import javax.imageio.ImageIO;
import java.awt.image.BufferedImage;
import java.io.PrintStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.*;
import java.util.concurrent.*;
import java.util.zip.CRC32;

public class RefBitmap {
    static String hex(byte[] b) { return HexFormat.of().formatHex(b); }
    static long crc(int[] argb) {
        CRC32 c = new CRC32();
        for (int p : argb) { c.update(p >>> 24); c.update(p >>> 16 & 0xFF); c.update(p >>> 8 & 0xFF); c.update(p & 0xFF); }
        return c.getValue();
    }
    static String dump(BitmapSubtitle s) {
        StringBuilder sb = new StringBuilder(s.width() + "x" + s.height());
        for (BitmapCue c : s.cues()) sb.append(';').append(c).append('#').append(crc(c.argb()));
        return sb.toString();
    }
    static final ExecutorService pool = Executors.newCachedThreadPool(r -> { Thread t = new Thread(r); t.setDaemon(true); return t; });
    static String guarded(Callable<BitmapSubtitle> call) {
        Future<BitmapSubtitle> f = pool.submit(call);
        try { String dump = dump(f.get(3, TimeUnit.SECONDS)); return dump.length() < 100 ? dump : "crc:" + Ref.crc(dump); }
        catch (TimeoutException e) { f.cancel(true); return "HANG"; }
        catch (Exception e) { return "ERR " + e.getCause().getClass().getSimpleName(); }
    }
    static String sheets(BitmapSubtitle s, String base) throws Exception {
        Path dir = Files.createTempDirectory("refsheet");
        List<Path> written = SpriteSheetWriter.write(s, dir, base);
        StringBuilder sb = new StringBuilder();
        for (Path p : written) {
            if (p.toString().endsWith(".png")) {
                BufferedImage img = ImageIO.read(p.toFile());
                int[] argb = img.getRGB(0, 0, img.getWidth(), img.getHeight(), null, 0, img.getWidth());
                sb.append(p.getFileName()).append(':').append(img.getWidth()).append('x').append(img.getHeight()).append(':').append(crc(argb)).append(',');
            } else {
                sb.append('\t').append(Ref.esc(Files.readString(p)));
            }
        }
        return sb.toString();
    }

    public static void run(PrintStream out, Random rnd) throws Exception {
        List<byte[]> pgs = new ArrayList<>();
        pgs.add(new PgsStreamBuilder(1920, 1080).show(1000, 700, 900, 400, 60, 235, 128, 128, 255).clear(3500)
                .show(5000, 100, 50, 20, 10, 180, 90, 200, 255).show(6000, 300, 60, 30, 12, 16, 128, 128, 77).clear(8000).build());
        pgs.add(new PgsStreamBuilder(720, 480).show(0, 10, 20, 300, 40, 100, 30, 220, 255, 0x80, 2).clear(1000)
                .show(47721858L - 1, 0, 0, 5, 5, 81, 240, 90, 128).build());
        PgsStreamBuilder many = new PgsStreamBuilder(1920, 1080);
        for (int i = 0; i < 25; i++) {
            many.show(i * 2000L, rnd.nextInt(1000), rnd.nextInt(900), 1 + rnd.nextInt(500), 1 + rnd.nextInt(50), rnd.nextInt(256), rnd.nextInt(256),
                    rnd.nextInt(256), rnd.nextInt(8) == 0 ? 0 : 1 + rnd.nextInt(255), new int[]{0x80, 0x40, 0x00}[rnd.nextInt(3)], 1 + rnd.nextInt(2));
            if (rnd.nextBoolean()) many.clear(i * 2000L + 1500);
        }
        pgs.add(many.build());
        for (int n = 0; n < pgs.size(); n++) {
            byte[] base = pgs.get(n);
            out.print("pgsbase\t" + n + "\t" + hex(base) + "\n");
            BitmapSubtitle whole = PgsParser.parse(base);
            out.print("pgs\t" + n + "\tid\t" + dump(whole) + "\n");
            out.print("sheet\tpgs\t" + n + "\t" + sheets(whole, "bsub_p" + n) + "\n");
            for (int cut = 0; cut < base.length; cut += Math.max(1, base.length / 150)) {
                byte[] data = Arrays.copyOf(base, cut);
                out.print("pgs\t" + n + "\tcut:" + cut + "\t" + guarded(() -> PgsParser.parse(data)) + "\n");
            }
            for (int i = 0; i < 300; i++) {
                byte[] data = base.clone();
                StringBuilder op = new StringBuilder("set");
                for (int m = 0; m <= i % 3; m++) {
                    int pos = rnd.nextInt(data.length), val = rnd.nextInt(256);
                    data[pos] = (byte) val;
                    op.append(':').append(pos).append('=').append(val);
                }
                out.print("pgs\t" + n + "\t" + op + "\t" + guarded(() -> PgsParser.parse(data)) + "\n");
            }
        }

        String palette = "000000, 111111, 222222, f0e010, 444444, 555555, 666666, 777777, 888888, 999999, aaaaaa, bbbbbb, cccccc, dddddd, eeeeee, ffffff";
        List<VobSubStreamBuilder> vobs = new ArrayList<>();
        vobs.add(new VobSubStreamBuilder("720x576", palette).cue(8880, 100, 400, 120, 60, 20, 200, 1).cue(12000, 0, 0, 120, 60, 20, 0, 1)
                .cue(15000, 10, 10, 100, 50, 16, 100, 3));
        vobs.add(new VobSubStreamBuilder(null, null).cue(0, 0, 0, 120, 60, 20, 100, 1).cue(3723004, 600, 500, 118, 59, 17, 30, 2));
        VobSubStreamBuilder manyVob = new VobSubStreamBuilder("720x480", palette);
        for (int i = 0; i < 40; i++) {
            int margin = 16 + rnd.nextInt(20);
            manyVob.cue(i * 3000L + rnd.nextInt(1000), rnd.nextInt(400), rnd.nextInt(400), 2 * margin + 16 + rnd.nextInt(200), 2 * margin + 1 + rnd.nextInt(60),
                    margin, rnd.nextInt(3) == 0 ? 0 : rnd.nextInt(400), 1 + rnd.nextInt(3));
        }
        vobs.add(manyVob);
        for (int n = 0; n < vobs.size(); n++) {
            List<String> idx = vobs.get(n).idxLines();
            byte[] base = vobs.get(n).subBytes();
            out.print("vobbase\t" + n + "\t" + Ref.esc(String.join("\n", idx)) + "\t" + hex(base) + "\n");
            BitmapSubtitle whole = VobSubParser.parse(idx, base);
            out.print("vob\t" + n + "\tid\t" + dump(whole) + "\n");
            out.print("sheet\tvob\t" + n + "\t" + sheets(whole, "bsub_v" + n) + "\n");
            for (int cut = 0; cut < base.length; cut += Math.max(1, base.length / 150)) {
                byte[] data = Arrays.copyOf(base, cut);
                out.print("vob\t" + n + "\tcut:" + cut + "\t" + guarded(() -> VobSubParser.parse(idx, data)) + "\n");
            }
            for (int i = 0; i < 600; i++) {
                byte[] data = base.clone();
                StringBuilder op = new StringBuilder("set");
                for (int m = 0; m <= i % 3; m++) {
                    int pos = rnd.nextInt(data.length), val = rnd.nextInt(256);
                    data[pos] = (byte) val;
                    op.append(':').append(pos).append('=').append(val);
                }
                out.print("vob\t" + n + "\t" + op + "\t" + guarded(() -> VobSubParser.parse(idx, data)) + "\n");
            }
        }
        String[][] idxCases = {
                {"size: 99999999999x1", "palette: 1, 2, 3", "timestamp: 00:00:01:000, filepos: zz", "  size: 640x480  "},
                {"size: 640x", "size:320x240trailing", "palette: " + palette + ", 123456", "timestamp: 00:00:01:000, filepos: 000000000"},
                {"palette: " + palette.replace("f0e010", "ff0e010"), "timestamp: 99:99:99:999, filepos: ffffffff", "timestamp: 00:00:02:000, filepos: 1ffffffff"},
                {"palette: " + palette.replace("f0e010", "xyz"), "Size: 10x10", "timestamp:00:00:00:000,filepos:0"},
                {"palette: " + palette.replace("f0e010", "-f0e010"), "size:  8x9", "timestamp: 0:0:0:5, filepos: 0", "timestamp: 00:00:01:000, filepos: 00000001d"},
                {"palette: " + palette + ",,,", "timestamp: 00:00:01:000, filepos: 0, extra"},
                {"palette: " + palette.replace("f0e010", "+f0e010"), "timestamp: 00:00:01:000, filepos: 0"},
                {"palette: " + palette.replace("f0e010", "ffffffff"), "timestamp: 00:00:01:000, filepos: 0"},
                {"palette: " + palette.replace("f0e010", "7fffffff"), "timestamp: 00:00:01:000, filepos: 0"},
                {"palette: " + palette.replace("f0e010, ", ","), "timestamp: 00:00:01:000, filepos: 0"},
                {"size: ١٢٣x٤٥٦", "timestamp: 00:00:01:000, filepos: 80000000", "timestamp: 00:00:02:000, filepos: 0"},
        };
        byte[] sub = vobs.get(0).subBytes();
        for (String[] lines : idxCases) {
            List<String> idx = List.of(lines);
            out.print("vobidx\t" + Ref.esc(String.join("\n", idx)) + "\t" + guarded(() -> VobSubParser.parse(idx, sub)) + "\n");
        }
    }
}
