using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Shapes;

namespace Flip;

/// <summary>
/// Il logo FLIP disegnato in vettoriale, identico a docs/assets/flip-logo.svg:
/// quadrato arrotondato arancione (raggio 23 su 100) con la F bianca spostata di (5, 3).
/// Le icone dell'eseguibile e del pacchetto Store sono generate dallo stesso disegno.
/// </summary>
internal static class BrandMark
{
    internal const string FPath = "M20 20H82L65 37H20Z M20 44H65L48 61H38V81H20Z";
    internal static readonly Color Orange = Color.FromRgb(0xFF, 0x7D, 0x1B);

    private static readonly Geometry FGeometry = CreateFGeometry();

    private static Geometry CreateFGeometry()
    {
        var geometry = Geometry.Parse(FPath).Clone();
        geometry.Transform = new TranslateTransform(5, 3);
        geometry.Freeze();
        return geometry;
    }

    /// <summary>Il logo completo, quadrato, del lato indicato in pixel indipendenti dal DPI.</summary>
    internal static FrameworkElement Create(double size)
    {
        var canvas = new Canvas { Width = 100, Height = 100 };
        canvas.Children.Add(new Rectangle
        {
            Width = 100,
            Height = 100,
            RadiusX = 23,
            RadiusY = 23,
            Fill = new SolidColorBrush(Orange),
        });
        canvas.Children.Add(new Path { Data = FGeometry, Fill = Brushes.White });
        return new Viewbox
        {
            Width = size,
            Height = size,
            Stretch = Stretch.Uniform,
            Child = canvas,
            SnapsToDevicePixels = true,
            IsHitTestVisible = false,
        };
    }
}
