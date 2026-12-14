param(
  [Parameter(Mandatory = $true)][string]$From,
  [Parameter(Mandatory = $true)][string]$To
)

Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

public static class PpmToPng
{
    public static void Convert(string input, string output)
    {
        byte[] data = File.ReadAllBytes(input);
        var tokens = new System.Collections.Generic.List<string>();
        int i = 0;
        while (i < data.Length && tokens.Count < 4)
        {
            while (i < data.Length && data[i] <= 32) i++;
            if (i >= data.Length) break;
            int start = i;
            while (i < data.Length && data[i] > 32) i++;
            tokens.Add(Encoding.ASCII.GetString(data, start, i - start));
        }
        if (tokens.Count < 4 || tokens[0] != "P6")
            throw new Exception("not a binary PPM: " + input);
        int width = int.Parse(tokens[1]);
        int height = int.Parse(tokens[2]);
        if (int.Parse(tokens[3]) != 255) throw new Exception("unsupported PPM max value");
        if (i < data.Length && data[i] <= 32) i++;

        int pixelBytes = width * height * 3;
        if (data.Length - i != pixelBytes)
            throw new Exception("PPM size mismatch: " + (data.Length - i) + " vs " + pixelBytes);

        using (var bmp = new Bitmap(width, height, PixelFormat.Format24bppRgb))
        {
            var bits = bmp.LockBits(new Rectangle(0, 0, width, height),
                ImageLockMode.WriteOnly, PixelFormat.Format24bppRgb);
            byte[] row = new byte[bits.Stride];
            for (int y = 0; y < height; y++)
            {
                int src = i + y * width * 3;
                for (int x = 0; x < width; x++)
                {
                    row[x * 3] = data[src + x * 3 + 2];
                    row[x * 3 + 1] = data[src + x * 3 + 1];
                    row[x * 3 + 2] = data[src + x * 3];
                }
                Marshal.Copy(row, 0, IntPtr.Add(bits.Scan0, y * bits.Stride), bits.Stride);
            }
            bmp.UnlockBits(bits);
            string dir = Path.GetDirectoryName(Path.GetFullPath(output));
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            bmp.Save(output, ImageFormat.Png);
        }
    }
}
'@

[PpmToPng]::Convert($From, $To)
Write-Host "$To ($From)"
