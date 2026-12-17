using System.Drawing;
using System.Windows.Forms;
using Color = System.Drawing.Color;
using Pen = System.Drawing.Pen;

namespace VoiceDrop;

internal sealed class TrayRenderer : ToolStripProfessionalRenderer
{
    protected override void OnRenderMenuItemBackground(ToolStripItemRenderEventArgs e)
    {
        if (!e.Item.Selected || !e.Item.Enabled) return;
        using var highlight = new SolidBrush(Color.FromArgb(62, 61, 65));
        e.Graphics.FillRectangle(highlight, new Rectangle(0, 0, e.Item.Width, e.Item.Height));
    }

    protected override void OnRenderToolStripBorder(ToolStripRenderEventArgs e)
    {
        using var pen = new Pen(Color.FromArgb(65, 64, 67));
        e.Graphics.DrawRectangle(pen, 0, 0, e.ToolStrip.Width - 1, e.ToolStrip.Height - 1);
    }

    protected override void OnRenderSeparator(ToolStripSeparatorRenderEventArgs e)
    {
        using var pen = new Pen(Color.FromArgb(61, 60, 64));
        int y = e.Item.Height / 2;
        e.Graphics.DrawLine(pen, 7, y, e.Item.Width - 7, y);
    }

    protected override void OnRenderItemText(ToolStripItemTextRenderEventArgs e)
    {
        e.TextColor = !e.Item.Enabled ? Color.FromArgb(154, 152, 160) :
            e.Item.Text == "退出 VoiceDrop" ? Color.FromArgb(255, 156, 132) : Color.WhiteSmoke;
        base.OnRenderItemText(e);
    }
}
